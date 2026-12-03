//! Real, process-backed [`Service`] implementation — spawns a service's
//! portable binary (see [`crate::services::binaries`]) and tracks it with
//! `sysinfo`.

use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::net::{Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
use tauri::{AppHandle, Emitter, Manager};

use super::binaries;
use super::database;
use super::db_engine;
use super::db_profiles;
use super::dev_server_failure::{self, StartFailure};
use super::dev_servers::{self, DevSpec};
use super::frameworks::PortMode;
use super::logs::{LogLine, LogSink, LogStream, Logs, LOG_EVENT};
use super::php_ini;
use super::php_pool;
use super::ports;
use super::postgres;
use super::redis;
use super::vhosts;
use super::{
    Service, ServiceHandle, ServiceInfo, ServiceManager, ServiceStatus, WorkerCount,
    CPU_HISTORY_LEN,
};
use crate::config::links;
use crate::utils::command::HiddenWindow;
use crate::utils::elevation;
use crate::utils::error::AppError;
use crate::utils::paths;
use crate::utils::sync::lock;

/// How many requests `php-cgi` serves before exiting on its own (default
/// 500). Set to `0` on every PHP spawn — see `ProcessService::command`.
const PHP_FCGI_MAX_REQUESTS_ENV: &str = "PHP_FCGI_MAX_REQUESTS";

/// Where Mailpit accepts mail — Mailpit's own default, and the port Laravel
/// Sail's docs and most tutorials already put in `MAIL_PORT`.
pub const MAILPIT_SMTP_PORT: u16 = 1025;

/// Mailpit's web UI and API — also its own default.
pub const MAILPIT_WEB_PORT: u16 = 8025;

#[cfg(test)]
fn no_op_sink() -> LogSink {
    Arc::new(|_line| {})
}

/// Called with a service's id when [`ProcessService::poll_pid`] finds its
/// tracked child gone without `stop()`/`force_stop()` having taken it first
/// — the one case that can only mean the process exited on its own. Same
/// callback shape as [`LogSink`] and for the same reason: `ProcessService`
/// stays constructible (and testable) without a live `AppHandle`, with
/// `real_services` the only place that wires it to a real notification.
pub type CrashSink = Arc<dyn Fn(&str) + Send + Sync>;

fn no_op_crash_sink() -> CrashSink {
    Arc::new(|_id| {})
}

/// Per-service launch recipe, applied once the binary is confirmed installed.
enum Launch {
    /// Runs with Rezure's own generated config (`services::vhosts`), which
    /// `include`s a `.conf` per detected project — the binary's own
    /// extracted `conf/nginx.conf` is never touched.
    Nginx,
    /// `php-cgi -b 127.0.0.1:<port>` — a stateless FastCGI TCP responder,
    /// not the built-in dev server. One process per worker, each on its own
    /// port (see `services::php_pool` for why there are several). There's no PHP-FPM on Windows; this is
    /// the standard substitute (what Laragon/XAMPP-style stacks use too).
    /// Only useful behind a reverse proxy that sets `SCRIPT_FILENAME` per
    /// request (i.e. an Nginx vhost) — visiting the port directly does
    /// nothing, unlike the old built-in-server mode.
    ///
    /// `None` follows `services::php`'s global active version, like the one
    /// PHP service that has always existed. `Some(version)` pins this
    /// instance to a specific version regardless of what's globally active —
    /// how a project can pin a version distinct from every other project's,
    /// each getting its own concurrently-running responder. See
    /// `services::php_pool` for how versions get ports and
    /// `ServiceManager::sync_php_pool` for how pinned instances are
    /// registered and torn down as projects change.
    Php { version: Option<String> },
    /// `mysqld --datadir=<dir> --port=<port>`, where all three of the binary,
    /// the datadir and the port come from whichever profile is active (see
    /// `services::db_profiles`) — resolved at spawn time, not construction,
    /// which is what makes switching profiles take effect on restart. An
    /// empty datadir is bootstrapped first, per engine.
    Database,
    /// `mailpit --smtp 127.0.0.1:1025 --listen 127.0.0.1:8025` — a local
    /// mail catcher: projects send to it over SMTP, and every message lands
    /// in its web UI instead of anyone's inbox. The one service with a
    /// second listener, which is why [`ProcessService::web_port`] exists.
    Mailpit,
    /// `postgres -D <datadir> -p 5432`, running whichever version is active
    /// (see `services::postgres`) on that major's own data directory, which
    /// is bootstrapped first when empty. A database like `Database`: waited
    /// on until it accepts connections, and asked to shut down rather than
    /// killed.
    Postgres,
    /// `redis-server --port 6379 --bind 127.0.0.1 --dir data\redis` — the
    /// store Laravel's queues, cache and Horizon use (see `services::redis`).
    /// Stateful like a database: waited on until it answers `PING`, and
    /// asked to `SHUTDOWN SAVE` rather than killed, so its snapshot is
    /// written first.
    Redis,
    /// A project's dev server: `cmd.exe /d /s /c "npm run dev -- --port …"`
    /// in the project folder — see `services::dev_servers`. Waited on until
    /// its port answers, like a database, but holds nothing a kill could
    /// damage, so it's stopped the way nginx is.
    DevServer(Box<DevSpec>),
}

/// The category a dev server is listed under.
pub const DEV_SERVER_CATEGORY: &str = "Dev server";

/// How many of a dev server's last output lines are read back, to say why
/// it didn't come up. Enough to reach back past a stack trace to the message
/// above it (`dev_server_failure::diagnose` picks that out).
const TAIL_LINES: usize = 40;

pub struct ProcessService {
    id: String,
    name: String,
    category: &'static str,
    /// The port the first worker binds; worker `n` binds `port + n`.
    port: u16,
    /// How many identical processes this service runs. 1 for everything but
    /// PHP — see `services::php_pool`.
    workers: u16,
    /// A second port the (single) process binds for a web UI, beside `port`.
    /// Checked before starting like `port` is, and what `ServiceInfo::web_url`
    /// points at.
    web_port: Option<u16>,
    launch: Launch,
    log_sink: LogSink,
    crash_sink: CrashSink,
    /// Set when [`Self::poll_pids`] finds a worker gone on its own; cleared
    /// by a start that brings every worker back, or by any stop. See
    /// [`Service::crashed`].
    crashed: AtomicBool,
    /// One slot per worker, `None` while that worker isn't running.
    children: Mutex<Vec<Option<Child>>>,
    sys: Mutex<System>,
    cpu_history: Mutex<Vec<u8>>,
    /// [`PHASE_IDLE`], or a start or stop in progress — reported as
    /// `Starting`/`Stopping`, since in either the process exists but isn't
    /// in `children`. Also what stops a second start from racing the first.
    phase: AtomicU8,
    /// When the service last wrote a line of output. See [`OutputClock`].
    output: OutputClock,
    /// Where its output is kept, line by line, before `log_sink` hears of
    /// it — its own buffers until [`ProcessService::with_logs`] shares the
    /// app's (see `services::logs`).
    logs: Logs,
    /// [`Logs::last_seq`] when the latest worker was spawned: a dev server's
    /// output after it is what it said this run — before it died, usually
    /// the whole explanation (a missing module, a syntax error).
    spawn_seq: AtomicU64,
    /// Why a dev server's last start failed, until the next start. See
    /// [`Service::start_failure`].
    start_failure: Mutex<Option<StartFailure>>,
}

const PHASE_IDLE: u8 = 0;
const PHASE_STARTING: u8 = 1;
const PHASE_STOPPING: u8 = 2;

/// When a service last wrote a line of output — how a database that is
/// slow to start (crash recovery on a large datadir logs as it goes) is
/// told apart from one that is stuck.
#[derive(Clone, Default)]
struct OutputClock(Arc<AtomicU64>);

/// The fixed point [`OutputClock`] counts from, so it can be one atomic.
fn clock_origin() -> Instant {
    static ORIGIN: OnceLock<Instant> = OnceLock::new();
    *ORIGIN.get_or_init(Instant::now)
}

impl OutputClock {
    fn touch(&self) {
        let now = clock_origin().elapsed().as_millis() as u64;
        self.0.store(now, Ordering::Relaxed);
    }

    fn quiet_for(&self) -> Duration {
        let now = clock_origin().elapsed().as_millis() as u64;
        Duration::from_millis(now.saturating_sub(self.0.load(Ordering::Relaxed)))
    }
}

fn empty_slots(workers: u16) -> Mutex<Vec<Option<Child>>> {
    Mutex::new((0..workers).map(|_| None).collect())
}

/// `%LOCALAPPDATA%\Rezure\data\<id>` — a service's own working data (PHP's
/// default docroot, MariaDB's datadir), separate from the versioned binary
/// cache under `binaries::install_root`.
fn runtime_dir(id: &str) -> Result<PathBuf, AppError> {
    Ok(paths::data()?.join(id))
}

/// Where a service's last-known PID is recorded across app restarts.
///
/// `child: Mutex<Option<Child>>` only lives as long as this `AppHandle`, so
/// if Rezure is force-closed or crashes while a service is running, the
/// next launch has no in-memory record of it — yet the OS process (and
/// whatever port it holds) is still alive, since Windows doesn't tie a
/// child's lifetime to its parent's. This file is the breadcrumb that lets
/// `reap_orphan` recognize and clean up exactly that leftover, and nothing
/// else — see its doc comment for the matching rule.
///
/// One file per worker. The first keeps the plain `service.pid` name every
/// single-process service has always used, so a leftover from a build that
/// predates workers is still recognized.
fn pid_file_path(id: &str, worker: u16) -> Result<PathBuf, AppError> {
    let file = match worker {
        0 => "service.pid".to_string(),
        n => format!("service-{n}.pid"),
    };
    Ok(runtime_dir(id)?.join(file))
}

impl ProcessService {
    pub fn nginx(log_sink: LogSink) -> Result<Self, AppError> {
        binaries::find("nginx")?; // fail fast if the manifest entry is ever missing
        Ok(Self {
            id: "nginx".to_string(),
            name: "Nginx".to_string(),
            category: "Web server",
            port: 80,
            workers: 1,
            web_port: None,
            launch: Launch::Nginx,
            log_sink,
            crash_sink: no_op_crash_sink(),
            crashed: AtomicBool::new(false),
            children: empty_slots(1),
            sys: Mutex::new(System::new()),
            cpu_history: Mutex::new(Vec::new()),
            phase: AtomicU8::new(PHASE_IDLE),
            output: OutputClock::default(),
            logs: Logs::new(),
            spawn_seq: AtomicU64::new(0),
            start_failure: Mutex::new(None),
        })
    }

    /// The default PHP service — follows `services::php`'s global active
    /// version and always binds the `php_pool::DEFAULT_BASE_PORT` block.
    /// Every project that hasn't pinned a version of its own is served by
    /// this one.
    pub fn php(log_sink: LogSink) -> Result<Self, AppError> {
        if binaries::family_packages("php").is_empty() {
            return Err(AppError::UnknownBinary("php".to_string()));
        }
        Ok(Self {
            id: "php".to_string(),
            name: "PHP".to_string(),
            category: "Runtime",
            port: php_pool::DEFAULT_BASE_PORT,
            workers: php_pool::WORKERS_PER_VERSION,
            web_port: None,
            launch: Launch::Php { version: None },
            log_sink,
            crash_sink: no_op_crash_sink(),
            crashed: AtomicBool::new(false),
            children: empty_slots(php_pool::WORKERS_PER_VERSION),
            sys: Mutex::new(System::new()),
            cpu_history: Mutex::new(Vec::new()),
            phase: AtomicU8::new(PHASE_IDLE),
            output: OutputClock::default(),
            logs: Logs::new(),
            spawn_seq: AtomicU64::new(0),
            start_failure: Mutex::new(None),
        })
    }

    /// A pooled PHP service pinned to one specific `version`, on its own
    /// port block starting at `port` — see `services::php_pool`. Unlike the other constructors this
    /// doesn't fail on a missing install: the caller (`ServiceManager::sync_php_pool`,
    /// fed from `php_pool::wanted`) only ever asks for a version it has
    /// already confirmed is installed, so there is nothing left to check
    /// here that wouldn't just be re-verifying the caller's own input.
    pub fn php_pinned(version: &str, port: u16, log_sink: LogSink) -> Self {
        Self {
            id: php_pool::service_id(version),
            name: format!("PHP {version}"),
            category: "Runtime",
            port,
            workers: php_pool::WORKERS_PER_VERSION,
            web_port: None,
            launch: Launch::Php {
                version: Some(version.to_string()),
            },
            log_sink,
            crash_sink: no_op_crash_sink(),
            crashed: AtomicBool::new(false),
            children: empty_slots(php_pool::WORKERS_PER_VERSION),
            sys: Mutex::new(System::new()),
            cpu_history: Mutex::new(Vec::new()),
            phase: AtomicU8::new(PHASE_IDLE),
            output: OutputClock::default(),
            logs: Logs::new(),
            spawn_seq: AtomicU64::new(0),
            start_failure: Mutex::new(None),
        }
    }

    /// The database service. Keeps the `mariadb` id it has always had — the
    /// frontend and stored logs key off it — while everything it actually
    /// runs now follows the active profile, which may well be MySQL.
    pub fn mariadb(log_sink: LogSink) -> Result<Self, AppError> {
        binaries::find("mariadb")?;
        Ok(Self {
            id: "mariadb".to_string(),
            name: "Database".to_string(),
            category: "Database",
            // Fallback only, for when no profile is resolvable — the real
            // port comes from the active profile via `current_port`.
            port: 3306,
            workers: 1,
            web_port: None,
            launch: Launch::Database,
            log_sink,
            crash_sink: no_op_crash_sink(),
            crashed: AtomicBool::new(false),
            children: empty_slots(1),
            sys: Mutex::new(System::new()),
            cpu_history: Mutex::new(Vec::new()),
            phase: AtomicU8::new(PHASE_IDLE),
            output: OutputClock::default(),
            logs: Logs::new(),
            spawn_seq: AtomicU64::new(0),
            start_failure: Mutex::new(None),
        })
    }

    /// The local mail catcher. Optional — unlike nginx and PHP, nothing else
    /// depends on it — so it's the one service that can be listed before
    /// it's installed, with an Install action in place of Start.
    pub fn mailpit(log_sink: LogSink) -> Result<Self, AppError> {
        binaries::find("mailpit")?;
        Ok(Self {
            id: "mailpit".to_string(),
            name: "Mailpit".to_string(),
            category: "Mail",
            port: MAILPIT_SMTP_PORT,
            workers: 1,
            web_port: Some(MAILPIT_WEB_PORT),
            launch: Launch::Mailpit,
            log_sink,
            crash_sink: no_op_crash_sink(),
            crashed: AtomicBool::new(false),
            children: empty_slots(1),
            sys: Mutex::new(System::new()),
            cpu_history: Mutex::new(Vec::new()),
            phase: AtomicU8::new(PHASE_IDLE),
            output: OutputClock::default(),
            logs: Logs::new(),
            spawn_seq: AtomicU64::new(0),
            start_failure: Mutex::new(None),
        })
    }

    /// PostgreSQL. Optional like Mailpit: listed before it's installed, with
    /// an Install action on its card — which installs the newest version
    /// (`installs::install_binary`).
    pub fn postgres(log_sink: LogSink) -> Self {
        Self {
            id: postgres::SERVICE_ID.to_string(),
            name: postgres::SERVICE_NAME.to_string(),
            category: "Database",
            port: postgres::PORT,
            workers: 1,
            web_port: None,
            launch: Launch::Postgres,
            log_sink,
            crash_sink: no_op_crash_sink(),
            crashed: AtomicBool::new(false),
            children: empty_slots(1),
            sys: Mutex::new(System::new()),
            cpu_history: Mutex::new(Vec::new()),
            phase: AtomicU8::new(PHASE_IDLE),
            output: OutputClock::default(),
            logs: Logs::new(),
            spawn_seq: AtomicU64::new(0),
            start_failure: Mutex::new(None),
        }
    }

    /// Redis. Optional like Mailpit: listed before it's installed, with an
    /// Install action on its card.
    pub fn redis(log_sink: LogSink) -> Result<Self, AppError> {
        binaries::find(redis::SERVICE_ID)?;
        Ok(Self {
            id: redis::SERVICE_ID.to_string(),
            name: redis::SERVICE_NAME.to_string(),
            category: "Cache",
            port: redis::PORT,
            workers: 1,
            web_port: None,
            launch: Launch::Redis,
            log_sink,
            crash_sink: no_op_crash_sink(),
            crashed: AtomicBool::new(false),
            children: empty_slots(1),
            sys: Mutex::new(System::new()),
            cpu_history: Mutex::new(Vec::new()),
            phase: AtomicU8::new(PHASE_IDLE),
            output: OutputClock::default(),
            logs: Logs::new(),
            spawn_seq: AtomicU64::new(0),
            start_failure: Mutex::new(None),
        })
    }

    /// A project's dev server, built from `spec` — see
    /// `ServiceManager::sync_dev_servers`, the only caller.
    pub fn dev_server(spec: &DevSpec, log_sink: LogSink) -> Self {
        Self {
            id: dev_servers::service_id(&spec.project_id),
            name: spec.name.clone(),
            category: DEV_SERVER_CATEGORY,
            port: spec.port,
            workers: 1,
            web_port: None,
            launch: Launch::DevServer(Box::new(spec.clone())),
            log_sink,
            crash_sink: no_op_crash_sink(),
            crashed: AtomicBool::new(false),
            children: empty_slots(1),
            sys: Mutex::new(System::new()),
            cpu_history: Mutex::new(Vec::new()),
            phase: AtomicU8::new(PHASE_IDLE),
            output: OutputClock::default(),
            logs: Logs::new(),
            spawn_seq: AtomicU64::new(0),
            start_failure: Mutex::new(None),
        }
    }

    /// Attaches the callback fired when this service is found to have
    /// crashed. A separate step from construction (rather than another
    /// constructor parameter) so the sixteen existing test call sites that
    /// only care about `log_sink` don't all need updating for a callback
    /// they never exercise.
    pub fn with_crash_sink(mut self, crash_sink: CrashSink) -> Self {
        self.crash_sink = crash_sink;
        self
    }

    /// Keeps this service's output in `logs`, the app's shared buffers,
    /// rather than its own. A separate step for the same reason as
    /// [`ProcessService::with_crash_sink`].
    pub fn with_logs(mut self, logs: Logs) -> Self {
        self.logs = logs;
        self
    }

    /// The version shown on the service card — for the default PHP service
    /// and the database, whichever one is active right now rather than a
    /// fixed manifest entry; for a pinned PHP instance, always its own
    /// pinned version.
    fn version(&self) -> String {
        match &self.launch {
            Launch::Php { version: Some(v) } => v.clone(),
            Launch::Php { version: None } => super::php::active_id(),
            Launch::Nginx => binaries::find("nginx")
                .map(|pkg| pkg.version.to_string())
                .unwrap_or_default(),
            Launch::Mailpit => binaries::find("mailpit")
                .map(|pkg| pkg.version.to_string())
                .unwrap_or_default(),
            Launch::Redis => binaries::find(redis::SERVICE_ID)
                .map(|pkg| pkg.version.to_string())
                .unwrap_or_default(),
            Launch::Database => db_profiles::active()
                .map(|profile| profile.version)
                .unwrap_or_default(),
            Launch::Postgres => postgres::active_id(),
            Launch::DevServer(spec) => spec.node_pin.clone().unwrap_or_else(super::node::active_id),
        }
    }

    /// The name shown on the service card. For the database this follows the
    /// active profile's engine, so a card reading "MariaDB" while MySQL is
    /// running can't happen.
    fn display_name(&self) -> String {
        match self.launch {
            Launch::Database => db_profiles::active()
                .map(|profile| profile.engine.label().to_string())
                .unwrap_or_else(|| self.name.to_string()),
            _ => self.name.to_string(),
        }
    }

    /// The port this service actually binds. Fixed for nginx and PHP; for
    /// the database it follows the active profile, which is what lets one
    /// profile sit on 3306 while another uses a different port.
    fn current_port(&self) -> u16 {
        match self.launch {
            Launch::Database => db_profiles::active()
                .map(|profile| profile.port)
                .unwrap_or(self.port),
            _ => self.port,
        }
    }

    /// The port worker `worker` binds.
    fn worker_port(&self, worker: u16) -> u16 {
        self.current_port() + worker
    }

    /// Every port spawning worker `worker` will bind: its own, plus the web
    /// UI's for the (only) worker of a service that has one.
    fn ports_for(&self, worker: u16) -> Vec<u16> {
        let mut ports = vec![self.worker_port(worker)];
        if worker == 0 {
            ports.extend(self.web_port);
        }
        ports
    }

    fn all_ports(&self) -> Vec<u16> {
        (0..self.workers).flat_map(|w| self.ports_for(w)).collect()
    }

    /// See `ServiceInfo::install_id`. Only services one download makes
    /// startable — PHP versions and MySQL-family engines are chosen on their
    /// own pages, not installed from a service card. PostgreSQL's card
    /// installs the newest version; picking another is the Switch page's job.
    fn install_id(&self) -> Option<&'static str> {
        match self.launch {
            Launch::Nginx => Some("nginx"),
            Launch::Mailpit => Some("mailpit"),
            Launch::Redis => Some(redis::SERVICE_ID),
            Launch::Postgres => Some(postgres::SERVICE_ID),
            Launch::Php { .. } | Launch::Database | Launch::DevServer(_) => None,
        }
    }

    /// A database, or Redis: waited on until it accepts connections, and
    /// asked to shut down cleanly before anything is killed.
    fn is_stateful(&self) -> bool {
        matches!(
            self.launch,
            Launch::Database | Launch::Postgres | Launch::Redis
        )
    }

    fn web_url(&self) -> Option<String> {
        self.web_port.map(|port| format!("http://127.0.0.1:{port}"))
    }

    /// The binary that actually ends up running.
    ///
    /// nginx and MariaDB are one pinned manifest version each. PHP is
    /// neither pinned nor necessarily in the manifest at all — it resolves
    /// through `services::php`, which scans what's installed on disk (a
    /// download or a folder the user dropped in) and follows whichever
    /// version is currently active, so a switch takes effect the next time
    /// the service starts. It's also the one case where the spawned binary
    /// differs from the one that identifies the install: `php.exe` is what
    /// gets found, `php-cgi.exe` beside it is what gets run.
    ///
    /// Shared by `command()` (to build the spawn) and `reap_orphan()` (to
    /// recognize a leftover from a previous run), so the two can never
    /// drift apart.
    fn resolved_exe(&self) -> Result<PathBuf, AppError> {
        match &self.launch {
            Launch::Php { version } => {
                let exe = match version {
                    Some(v) => super::php::exe_for(v)?,
                    None => super::php::active_exe()?,
                };
                Ok(exe
                    .parent()
                    .ok_or_else(|| AppError::Io("php.exe has no parent directory".to_string()))?
                    .join("php-cgi.exe"))
            }
            Launch::Nginx => binaries::exe_path(binaries::find("nginx")?),
            Launch::Mailpit => binaries::exe_path(binaries::find("mailpit")?),
            Launch::Redis => binaries::exe_path(binaries::find(redis::SERVICE_ID)?),
            // Resolved through the active profile, so a switch to a MySQL
            // profile spawns MySQL's own `mysqld.exe`, not MariaDB's.
            Launch::Database => {
                let profile = db_profiles::active()
                    .ok_or_else(|| AppError::BinaryNotInstalled("Database".to_string()))?;
                db_profiles::resolve_server_exe(&profile)
            }
            Launch::Postgres => postgres::active_exe(),
            // What's spawned; the dev server itself runs under it.
            Launch::DevServer(_) => Ok(dev_servers::shell()),
        }
    }

    /// Builds the `Command` to spawn, preparing any per-service runtime
    /// state (PHP's docroot, MariaDB's data directory) it needs first.
    /// `port` is the worker's own port; only PHP has more than one.
    fn command(&self, port: u16) -> Result<Command, AppError> {
        let exe = self.resolved_exe()?;

        let mut cmd = match &self.launch {
            Launch::Nginx => {
                let config_path = vhosts::ensure_main_config(&exe)?;
                let mut cmd = Command::new(&exe);
                cmd.args(["-c".as_ref(), config_path.as_os_str()])
                    .args(["-p".as_ref(), vhosts::nginx_runtime_dir()?.as_os_str()]);
                cmd
            }
            Launch::Php { .. } => {
                let ini_path = php_ini::ensure_php_ini(&exe)?;
                let mut cmd = Command::new(&exe);
                cmd.arg("-c")
                    .arg(&ini_path)
                    .arg("-b")
                    .arg(format!("127.0.0.1:{port}"));
                // `-c` above names a file this start just overwrote, so it is
                // no place for a user's own settings. The scan directory is
                // the one PHP reads *after* it and Rezure never writes into,
                // which is what makes configuring the web PHP possible at all.
                // Same environment as every other PHP Rezure spawns.
                php_ini::apply_process_env(&mut cmd, &exe)?;
                // php-cgi exits on its own after 500 requests unless told
                // otherwise — it expects a supervisor like PHP-FPM to replace
                // it, which Windows doesn't have. A busy project (webhooks,
                // Livewire polling) crosses that in minutes, and every
                // request after is a 502. 0 means "never recycle".
                cmd.env(PHP_FCGI_MAX_REQUESTS_ENV, "0");
                cmd
            }
            Launch::Database => {
                let profile = db_profiles::active()
                    .ok_or_else(|| AppError::BinaryNotInstalled("Database".to_string()))?;
                let data_dir = PathBuf::from(&profile.datadir_path);

                // Only ever writes into a folder that's empty — an adopted
                // datadir already holds someone's data and is opened as-is.
                if db_engine::needs_bootstrap(&data_dir) {
                    profile.engine.bootstrap(&exe, &data_dir)?;
                    // The datadir is now this binary's version, whatever
                    // the profile was seeded with — see
                    // `db_profiles::resolve_server_exe`.
                    db_profiles::record_version(&profile.id, &exe);
                }

                let mut cmd = Command::new(&exe);

                // `--defaults-file` has to come first — mysqld rejects it in
                // any other position. It carries the settings the datadir was
                // created under, `plugin_dir` above all: without it the server
                // can't load Aria, and an Aria `mysql.db` privilege table then
                // reads as "Incorrect file format 'db'" and startup aborts.
                // This is why Laragon and XAMPP both pass it, and why adopting
                // their data means adopting their config too.
                if let Some(defaults) = &profile.defaults_file {
                    cmd.arg(format!("--defaults-file={defaults}"));
                }

                // Everything after the defaults file overrides it, which is
                // what makes a per-profile port work even though the adopted
                // `my.ini` names one of its own.
                if let Some(basedir) = exe.parent().and_then(|bin| bin.parent()) {
                    cmd.arg(format!("--basedir={}", basedir.display()));
                }
                cmd.arg(format!("--datadir={}", data_dir.display()))
                    .arg(format!("--port={}", profile.port))
                    .arg("--bind-address=127.0.0.1")
                    .arg("--console")
                    .args(profile.engine.fast_startup_args(&profile.version));
                cmd
            }
            Launch::Mailpit => {
                // A file rather than Mailpit's default temporary database, so
                // caught mail survives a restart of the service or the app —
                // the reset link from ten minutes ago is still there.
                let dir = runtime_dir(&self.id)?;
                fs::create_dir_all(&dir).map_err(|e| AppError::ProcessBootstrapFailed {
                    name: self.name.clone(),
                    reason: format!("could not create {}: {e}", dir.display()),
                })?;
                let mut cmd = Command::new(&exe);
                cmd.arg("--smtp")
                    .arg(format!("127.0.0.1:{port}"))
                    .arg("--listen")
                    .arg(format!(
                        "127.0.0.1:{}",
                        self.web_port.unwrap_or(MAILPIT_WEB_PORT)
                    ))
                    .arg("--database")
                    .arg(dir.join("mailpit.db"))
                    // A project's `.env` often carries SMTP credentials meant
                    // for a real provider. Accepting any (or none) is what lets
                    // it send here unchanged apart from host and port — the
                    // mail never leaves this machine either way.
                    .arg("--smtp-auth-accept-any")
                    .arg("--smtp-auth-allow-insecure")
                    // Rezure pins and updates the binary itself; Mailpit's own
                    // "new version available" banner would point the user at a
                    // download Rezure doesn't manage.
                    .arg("--disable-version-check");
                cmd
            }
            Launch::Postgres => {
                // Refused before anything is written: started elevated,
                // PostgreSQL exits at once, and that would only read as "the
                // server exited during startup".
                if elevation::is_elevated() {
                    return Err(AppError::PostgresElevated);
                }
                let data_dir = postgres::data_dir(&postgres::active_id())?;
                if db_engine::needs_bootstrap(&data_dir) {
                    postgres::bootstrap(&exe, &data_dir)?;
                }
                let mut cmd = Command::new(&exe);
                cmd.arg("-D")
                    .arg(&data_dir)
                    .arg("-p")
                    .arg(port.to_string())
                    // Loopback only, like the MariaDB service: `trust`
                    // authentication is safe only because nothing off this
                    // machine can connect.
                    .args(["-c", "listen_addresses=127.0.0.1"]);
                cmd
            }
            Launch::Redis => {
                let dir = runtime_dir(&self.id)?;
                fs::create_dir_all(&dir).map_err(|e| AppError::ProcessBootstrapFailed {
                    name: self.name.clone(),
                    reason: format!("could not create {}: {e}", dir.display()),
                })?;
                let mut cmd = Command::new(&exe);
                // No config file: everything is on the command line, so
                // there is nothing on disk for a start to overwrite or for
                // the user to break. Redis's own default snapshot schedule
                // applies.
                cmd.arg("--port")
                    .arg(port.to_string())
                    // Loopback only, like the databases: no password is
                    // safe only because nothing off this machine connects.
                    .args(["--bind", "127.0.0.1"])
                    .args(["--protected-mode", "yes"])
                    .arg("--dir")
                    .arg(&dir)
                    .args(["--dbfilename", "dump.rdb"])
                    .args(["--appendonly", "no"])
                    // Redis's default (10000) needs more file descriptors
                    // than the MSYS2 runtime allows (3200), and every start
                    // would log that as a failure before lowering it
                    // anyway. A thousand clients is far more than a
                    // machine's projects and Horizon workers open.
                    .args(["--maxclients", "1000"])
                    // Empty: to stdout, where the log readers pick it up.
                    .args(["--logfile", ""]);
                // Its `msys-*.dll` runtime sits beside the exe.
                if let Some(bin) = exe.parent() {
                    cmd.current_dir(bin);
                }
                cmd
            }
            Launch::DevServer(spec) => dev_servers::command(spec)?,
        };

        // Piped, not inherited: a GUI-subsystem build has no console handles
        // to inherit, and piping is what lets us stream lines out below.
        //
        // `hidden()` on top of that because piping the streams is not enough
        // on Windows: nginx, php-cgi and mysqld are console-subsystem exes,
        // so without `CREATE_NO_WINDOW` each one pops its own console window
        // when it starts. Applied here, at the one place every service's
        // command is finalized, so no launch arm can forget it.
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .hidden();
        Ok(cmd)
    }

    /// The address this service actually binds to — must match `command()`
    /// exactly, since that's what makes the port-conflict check meaningful.
    fn bind_addr(&self) -> &'static str {
        match self.launch {
            Launch::Nginx => "0.0.0.0",
            Launch::Php { .. }
            | Launch::Database
            | Launch::Mailpit
            | Launch::Postgres
            | Launch::Redis
            | Launch::DevServer(_) => "127.0.0.1",
        }
    }

    /// Spawns a thread per stream that keeps each line in `logs` and passes
    /// it on to `log_sink` as it's written, until the pipe closes (the
    /// process exits or is killed) — no shutdown signal needed, it just runs
    /// out of input.
    fn spawn_log_readers(&self, child: &mut Child) {
        if let Some(stdout) = child.stdout.take() {
            spawn_log_reader(
                self.logs.clone(),
                self.log_sink.clone(),
                self.output.clone(),
                self.id.clone(),
                LogStream::Stdout,
                stdout,
            );
        }
        if let Some(stderr) = child.stderr.take() {
            spawn_log_reader(
                self.logs.clone(),
                self.log_sink.clone(),
                self.output.clone(),
                self.id.clone(),
                LogStream::Stderr,
                stderr,
            );
        }
    }

    /// The PIDs of every worker still alive, reaping (and clearing the slot
    /// of) any that has exited.
    ///
    /// `stop()`/`force_stop()` always take the children out of this `Mutex`
    /// themselves before waiting on them, so by the time this can observe
    /// `try_wait()` reporting an exit, the process was never handed to
    /// either of them — the one way that happens is the process dying on
    /// its own. That marks the service crashed, so the supervisor brings
    /// the worker back; `crash_sink` (the user-facing notification) only
    /// fires once *no* worker is left, since with some still up the service
    /// is degraded, not down, and nginx is already routing around the gap.
    fn poll_pids(&self) -> Vec<u32> {
        let mut children = lock(&self.children);
        let mut live = Vec::new();
        let mut exited = 0;
        for slot in children.iter_mut() {
            let Some(child) = slot.as_mut() else {
                continue;
            };
            match child.try_wait() {
                Ok(None) => live.push(child.id()),
                Ok(Some(_status)) => {
                    *slot = None;
                    exited += 1;
                }
                Err(_) => *slot = None,
            }
        }
        drop(children);

        if exited > 0 {
            self.crashed.store(true, Ordering::SeqCst);
            if live.is_empty() {
                (self.crash_sink)(&self.id);
            } else {
                log::warn!(
                    "{}: {exited} worker(s) exited unexpectedly, {} still serving",
                    self.id,
                    live.len()
                );
            }
        }
        live
    }

    /// Which worker slots are empty right now, after reaping any that exited.
    fn missing_workers(&self) -> Vec<u16> {
        self.poll_pids();
        lock(&self.children)
            .iter()
            .zip(0..)
            .filter(|(slot, _)| slot.is_none())
            .map(|(_, worker)| worker)
            .collect()
    }

    /// Refreshes the workers' CPU usage via the service's own long-lived
    /// `System`, appending their sum to the sparkline history. A single
    /// refresh with no prior baseline reads as 0% — expected right after a
    /// fresh start, and self-corrects on the next call.
    fn sample_cpu(&self, pids: &[u32]) -> Option<u8> {
        let pids: Vec<Pid> = pids.iter().map(|pid| Pid::from_u32(*pid)).collect();
        let cpu = {
            let mut sys = lock(&self.sys);
            sys.refresh_processes_specifics(
                ProcessesToUpdate::Some(&pids),
                true,
                ProcessRefreshKind::nothing().with_cpu(),
            );
            let samples: Vec<f32> = pids
                .iter()
                .filter_map(|pid| sys.process(*pid).map(|p| p.cpu_usage()))
                .collect();
            if samples.is_empty() {
                return None;
            }
            samples.iter().sum::<f32>()
        };

        let sample = cpu.round().clamp(0.0, 100.0) as u8;
        let mut history = lock(&self.cpu_history);
        history.push(sample);
        if history.len() > CPU_HISTORY_LEN {
            let excess = history.len() - CPU_HISTORY_LEN;
            history.drain(0..excess);
        }
        Some(sample)
    }
}

fn spawn_log_reader(
    logs: Logs,
    sink: LogSink,
    output: OutputClock,
    service_id: String,
    stream: LogStream,
    reader: impl Read + Send + 'static,
) {
    std::thread::spawn(move || {
        for line in BufReader::new(reader).lines() {
            let Ok(line) = line else { break };
            output.touch();
            sink(&logs.push(&service_id, stream, &line));
        }
    });
}

/// Binds `addr:port` just to immediately drop the listener and free it
/// again — if the bind itself fails, something else already owns it. This
/// can't fully rule out a race against whatever grabs the port between the
/// check and the real spawn, but it catches the common case (another dev
/// server, or a leftover process) before wasting time trying to start.
///
/// `addr` matters more than it looks: Windows, unlike Linux, generally
/// allows a `0.0.0.0:PORT` bind and a `127.0.0.1:PORT` bind to coexist
/// without `SO_EXCLUSIVEADDRUSE` (which `std`/`socket2` don't expose), so
/// checking the wrong address can silently miss a real conflict. Probing
/// the exact address the service itself will bind to is the check this
/// can actually make reliably.
fn ensure_port_available(addr: &str, port: u16, name: &str) -> Result<(), AppError> {
    if TcpListener::bind((addr, port)).is_ok() {
        return Ok(());
    }

    // Naming the holder turns a dead end into something actionable — most
    // often it's one of Rezure's own orphans, which it can simply take back.
    Err(match super::ports::holder(port) {
        Some(holder) => AppError::PortInUseBy {
            port,
            name: name.to_string(),
            holder: holder.description,
        },
        None => AppError::PortInUse {
            port,
            name: name.to_string(),
        },
    })
}

/// How long a database server gets to flush and close on its own before
/// it's force-killed.
///
/// Generous on purpose. A clean InnoDB shutdown has to flush dirty pages,
/// and the whole point of the profile switcher is pointing at datadirs
/// measured in gigabytes — a timeout tuned for Rezure's own near-empty
/// datadir would force-kill exactly the large, valuable ones. A kill here
/// isn't cheap either: it is paid back as crash recovery on the next start.
const GRACEFUL_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(120);

/// Asks a running server to shut down cleanly, so InnoDB flushes and closes
/// its tablespaces instead of being cut off mid-write.
///
/// The `MySQLShutdown<pid>` event comes first: it needs no login, which
/// matters for an adopted datadir whose root has a password. `mysqladmin
/// shutdown` stays as the fallback for a build that doesn't create the
/// event. `mysqladmin.exe` is spelled the same on both engines — MariaDB
/// ships it as an alias beside `mariadb-admin.exe`.
///
/// Returns whether the *request* was accepted; the caller still waits for
/// the process to actually go.
fn request_graceful_shutdown(server_exe: &Path, pid: u32, port: u16) -> bool {
    if db_engine::signal_shutdown_event(pid) {
        return true;
    }

    let Some(bin_dir) = server_exe.parent() else {
        return false;
    };
    let admin = bin_dir.join(db_engine::ADMIN_EXE);
    if !admin.is_file() {
        return false;
    }

    Command::new(&admin)
        .args([
            "--protocol=TCP",
            "-h",
            database::HOST,
            "-P",
            &port.to_string(),
            "-u",
            database::USER,
            // A server that is up but not answering would otherwise hold
            // this for the OS's TCP timeout before the kill fallback runs.
            "--connect-timeout=5",
            "shutdown",
        ])
        .hidden()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

/// How long a starting database may go without writing a line of output
/// before Rezure calls it stuck.
///
/// Silence, not total time, is the measure. Crash recovery on a large
/// InnoDB datadir can take minutes, and the old fixed 45 s deadline cut
/// exactly those starts short — killing the server mid-recovery, so the
/// user's second Start had to pick the recovery up again. Both engines log
/// recovery progress as they go, so a server still writing is still
/// working.
const READY_QUIET_TIMEOUT: Duration = Duration::from_secs(90);

/// The outer bound however chatty the server is, so a start can't wait
/// forever.
const READY_MAX_TIMEOUT: Duration = Duration::from_secs(15 * 60);

const READY_POLL_INTERVAL: Duration = Duration::from_millis(200);

/// How long a starting dev server may go without output or a listener.
/// Generous: `ng serve` only listens once its first build is done, and on a
/// large project that build can print nothing for a minute or more.
const DEV_READY_QUIET_TIMEOUT: Duration = Duration::from_secs(120);

/// The outer bound for a dev server, however much it logs.
const DEV_READY_MAX_TIMEOUT: Duration = Duration::from_secs(300);

/// When a `fixed` dev server listening somewhere else is reported.
const DEV_WRONG_PORT_FIXED: Duration = Duration::from_secs(4);

/// The same for a dev server Rezure told its port — later, since some open
/// a helper port before the real one.
const DEV_WRONG_PORT_TOLD: Duration = Duration::from_secs(20);

/// Whether something answers on `port` over either loopback address. Vite
/// listens on `localhost`, which on most Windows machines means `::1` only.
fn dev_server_answers(port: u16) -> bool {
    let timeout = Duration::from_millis(250);
    [
        SocketAddr::from(([127, 0, 0, 1], port)),
        SocketAddr::from((Ipv6Addr::LOCALHOST, port)),
    ]
    .iter()
    .any(|addr| TcpStream::connect_timeout(addr, timeout).is_ok())
}

/// Why a database didn't come up.
#[derive(Debug, PartialEq, Eq)]
enum NotReady {
    /// The process is gone — it reported its own failure.
    Exited(String),
    /// Still running, but silent for [`READY_QUIET_TIMEOUT`].
    Quiet,
    /// Still running at [`READY_MAX_TIMEOUT`].
    TooLong,
}

impl NotReady {
    /// Whether the process is still there to be shut down.
    fn still_running(&self) -> bool {
        !matches!(self, NotReady::Exited(_))
    }

    fn reason(&self) -> String {
        match self {
            NotReady::Exited(reason) => reason.clone(),
            NotReady::Quiet => format!(
                "the server stopped responding: no output and no connections for {}s",
                READY_QUIET_TIMEOUT.as_secs()
            ),
            NotReady::TooLong => format!(
                "the server was still starting after {} minutes",
                READY_MAX_TIMEOUT.as_secs() / 60
            ),
        }
    }
}

/// Waits until the server is actually accepting connections, or has died
/// trying.
///
/// A successful `spawn()` only means the process was created. `mysqld` does
/// the work that can fail — opening the datadir, loading privilege tables —
/// *after* that, and exits if any of it goes wrong. Reporting "running" on
/// spawn alone is how a fatal startup error reaches the user as unexplained
/// log lines instead of a failed action, which is exactly what happened
/// when a datadir turned out not to be openable.
///
/// Returns the process's own last words when it didn't come up, so the
/// caller can say *why* rather than just that it didn't.
///
/// `ready` is the check itself — a TCP connect for MySQL, `pg_isready` for
/// PostgreSQL, which takes connections on its port before it can serve them.
fn wait_until_accepting(
    child: &mut Child,
    ready: impl Fn() -> bool,
    output: &OutputClock,
) -> Result<(), NotReady> {
    wait_for_readiness(
        || child.try_wait().map(|status| status.map(|s| s.to_string())),
        ready,
        output,
        ReadyLimits {
            quiet: READY_QUIET_TIMEOUT,
            max: READY_MAX_TIMEOUT,
            poll: READY_POLL_INTERVAL,
        },
    )
}

struct ReadyLimits {
    quiet: Duration,
    max: Duration,
    poll: Duration,
}

/// [`wait_until_accepting`] with the process and the limits passed in, so
/// the timing rules can be tested without a real server.
fn wait_for_readiness(
    mut exit_status: impl FnMut() -> std::io::Result<Option<String>>,
    ready: impl Fn() -> bool,
    output: &OutputClock,
    limits: ReadyLimits,
) -> Result<(), NotReady> {
    let started = Instant::now();
    loop {
        // A dead process will never start listening — check it first so a
        // fast failure is reported immediately rather than after a timeout.
        match exit_status() {
            Ok(Some(status)) => {
                return Err(NotReady::Exited(format!(
                    "the server exited during startup ({status})"
                )));
            }
            Err(err) => {
                return Err(NotReady::Exited(format!(
                    "could not check on the server: {err}"
                )))
            }
            Ok(None) => {}
        }

        if ready() {
            return Ok(());
        }
        if started.elapsed() >= limits.max {
            return Err(NotReady::TooLong);
        }
        if output.quiet_for() >= limits.quiet {
            return Err(NotReady::Quiet);
        }
        std::thread::sleep(limits.poll);
    }
}

/// Polls until `child` exits or `timeout` elapses.
fn wait_for_exit(child: &mut Child, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        match child.try_wait() {
            Ok(Some(_)) => return true,
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(_) => return false,
        }
    }
    false
}

impl Service for ProcessService {
    fn id(&self) -> &str {
        &self.id
    }

    fn info(&self) -> ServiceInfo {
        let pids = self.poll_pids();

        let cpu_percent = if pids.is_empty() {
            lock(&self.cpu_history).clear();
            None
        } else {
            self.sample_cpu(&pids)
        };

        // Best-effort: an empty version just leaves the badge blank, which
        // is the honest answer when nothing is installed to report on.
        let version = self.version();

        ServiceInfo {
            id: self.id.to_string(),
            name: self.display_name(),
            category: self.category.to_string(),
            // Running while any worker is: a partly-down PHP still serves
            // every request, just with less headroom — `workers` says how
            // much.
            status: match self.phase.load(Ordering::SeqCst) {
                PHASE_STARTING => ServiceStatus::Starting,
                PHASE_STOPPING => ServiceStatus::Stopping,
                _ if pids.is_empty() => ServiceStatus::Stopped,
                _ => ServiceStatus::Running,
            },
            version,
            port: self.current_port(),
            cpu_percent,
            cpu_history: lock(&self.cpu_history).clone(),
            workers: (self.workers > 1).then_some(WorkerCount {
                running: pids.len() as u16,
                total: self.workers,
            }),
            ports: self.all_ports(),
            installed: self.resolved_exe().is_ok_and(|exe| exe.is_file()),
            install_id: self.install_id().map(str::to_string),
            web_url: self.web_url(),
            endpoint: None,
        }
    }

    /// Starts every worker that isn't running. On a stopped service that's
    /// all of them; on one where only some workers died, it's just those —
    /// the survivors keep serving untouched, which is what lets the
    /// supervisor heal a lost PHP worker without dropping requests in flight
    /// on the others.
    fn start(&self) -> Result<ServiceInfo, AppError> {
        // A second Start while the first is still waiting on the server (or
        // one during a stop) would otherwise spawn another server against
        // the same datadir — "Start all" doesn't know a row is mid-start.
        let Some(_phase) = Phase::try_enter(&self.phase, PHASE_STARTING) else {
            return Ok(self.info());
        };
        self.start_missing()?;
        drop(_phase);
        Ok(self.info())
    }

    /// Stops the service, giving a database the chance to close cleanly
    /// first.
    ///
    /// nginx and `php-cgi` hold no state worth flushing, so they go straight
    /// to `kill_process_tree`. A database does not: force-killing `mysqld`
    /// leaves the datadir needing crash recovery on next start, and against
    /// an adopted multi-gigabyte datadir that is somebody's real data. So it
    /// is asked to shut down, given [`GRACEFUL_SHUTDOWN_TIMEOUT`] to do it,
    /// and only force-killed if it doesn't — a hung server still has to be
    /// stoppable.
    fn stop(&self) -> Result<ServiceInfo, AppError> {
        self.shut_down(true)
    }

    /// Skips the shutdown request entirely and kills the process tree.
    ///
    /// Deliberately available even though [`Service::stop`] already falls
    /// back to killing: that fallback only happens *after* the full
    /// shutdown timeout, and a user watching a hung server doesn't want to
    /// wait it out. For a database this means the datadir is left needing
    /// crash recovery, which is why the UI asks before doing it.
    fn force_stop(&self) -> Result<ServiceInfo, AppError> {
        self.shut_down(false)
    }

    fn crashed(&self) -> bool {
        // Polling here is what lets a crash be noticed with no window open:
        // otherwise only `info()` looks, and only when the UI asks.
        self.poll_pids();
        self.crashed.load(Ordering::SeqCst)
    }

    /// PHP only. nginx is left to the user for now, and a database never:
    /// restarting one that just died can loop it through crash recovery
    /// against somebody's real datadir.
    fn restarts_on_crash(&self) -> bool {
        matches!(self.launch, Launch::Php { .. })
    }

    fn start_failure(&self) -> Option<StartFailure> {
        lock(&self.start_failure).clone()
    }
}

/// Holds [`ProcessService::phase`] at a start or stop for as long as it
/// lives, and puts it back to idle when dropped — on every return path,
/// error ones included.
struct Phase<'a>(&'a AtomicU8);

impl<'a> Phase<'a> {
    /// Enters `phase` only from idle; `None` if something else is under way.
    fn try_enter(slot: &'a AtomicU8, phase: u8) -> Option<Self> {
        slot.compare_exchange(PHASE_IDLE, phase, Ordering::SeqCst, Ordering::SeqCst)
            .ok()
            .map(|_| Self(slot))
    }
}

impl Drop for Phase<'_> {
    fn drop(&mut self) {
        self.0.store(PHASE_IDLE, Ordering::SeqCst);
    }
}

impl ProcessService {
    /// The body of [`Service::start`]: brings up every worker that isn't
    /// running.
    fn start_missing(&self) -> Result<(), AppError> {
        let missing = self.missing_workers();
        if missing.is_empty() {
            return Ok(());
        }

        // Resolving the exe *is* the installed check now: for PHP there's no
        // manifest entry to look up, just whatever the disk scan found.
        //
        // The resolver's own error is passed through, not flattened into
        // "not installed": for the database it says *which* version the
        // profile needs, and "binary not installed" right after the user
        // installed one from the catalog sends them looking in the wrong
        // place.
        match self.resolved_exe() {
            Ok(exe) if exe.is_file() => {}
            Ok(_) => return Err(AppError::BinaryNotInstalled(self.name.to_string())),
            Err(err) => return Err(err),
        }

        // Only the workers about to be spawned are checked: the ones already
        // running hold their ports legitimately. Every port is checked
        // before anything is spawned, so a conflict on the last worker's
        // port doesn't leave the first ones started for nothing.
        for &worker in &missing {
            self.reap_orphan(worker)?;
        }
        // A copy started from a terminal would make this one fail (Astro and
        // Next keep a lock file) or fight it for the port — said up front, by
        // name, rather than as whatever the second copy dies of.
        if let Launch::DevServer(spec) = &self.launch {
            if let Some(servers) = dev_servers::outside_servers(std::slice::from_ref(spec.as_ref()))
                .remove(&spec.project_id)
            {
                return Err(AppError::DevServerNotReady {
                    name: self.name.clone(),
                    reason: dev_servers::DevServerIssue::AlreadyRunning { servers }.describe(),
                });
            }
        }
        for &worker in &missing {
            for port in self.ports_for(worker) {
                ensure_port_available(self.bind_addr(), port, &self.name)?;
                if matches!(self.launch, Launch::DevServer(_)) {
                    // Vite listens on `::1` only on most machines, which the
                    // IPv4 bind above can't see.
                    if let Some(holder) = ports::holder(port) {
                        return Err(AppError::PortInUseBy {
                            port,
                            name: self.name.clone(),
                            holder: holder.description,
                        });
                    }
                }
            }
        }

        let mut spawned: Vec<(u16, Child)> = Vec::new();
        for &worker in &missing {
            match self.spawn_worker(worker) {
                Ok(child) => spawned.push((worker, child)),
                Err(err) => {
                    self.discard(spawned);
                    return Err(err);
                }
            }
        }

        // A dev server is waited on too: `npm` starting is not the server
        // listening, and the browser Open is about to point at it would get
        // a 502 in between.
        if let Launch::DevServer(spec) = &self.launch {
            if let Some((_, child)) = spawned.first_mut() {
                if let Err(failure) = self.wait_for_dev_server(child, spec) {
                    self.discard(spawned);
                    let reason = failure.reason();
                    *lock(&self.start_failure) = Some(failure);
                    return Err(AppError::DevServerFailed {
                        name: self.name.clone(),
                        reason,
                    });
                }
            }
        }

        // Of Rezure's own services, only a database is waited on. nginx and
        // `php-cgi` either bind or die immediately, while a database does its
        // riskiest work — opening somebody's datadir — after the process
        // already exists, so "spawned" and "working" are genuinely different
        // answers for it alone.
        if self.is_stateful() {
            if let Some((_, child)) = spawned.first_mut() {
                if let Err(not_ready) = wait_until_accepting(child, self.readiness(), &self.output)
                {
                    // It never came up, so nothing should be tracking it as
                    // running — and a half-started server must not be left
                    // holding the datadir. One that is still alive is asked
                    // to close first: killing it mid-recovery only leaves
                    // the next start more recovery to do.
                    if not_ready.still_running() {
                        self.abandon(spawned);
                    } else {
                        self.discard(spawned);
                    }
                    return Err(AppError::ProcessSpawnFailed {
                        name: self.display_name(),
                        reason: not_ready.reason(),
                    });
                }
            }
        }

        let mut children = lock(&self.children);
        for (worker, child) in spawned {
            children[usize::from(worker)] = Some(child);
        }
        drop(children);
        self.crashed.store(false, Ordering::SeqCst);
        Ok(())
    }

    /// The one stop path. `graceful` decides whether the process is asked to
    /// close itself first or simply killed.
    fn shut_down(&self, graceful: bool) -> Result<ServiceInfo, AppError> {
        // A deliberate stop settles whatever crash came before it — the user
        // has made a call, and the supervisor must not overrule it.
        self.crashed.store(false, Ordering::SeqCst);

        // Taken out of the lock before waiting on them: a clean database
        // shutdown can take a while, and `info()` needs that lock to answer
        // the Services page in the meantime — `phase` is what tells it the
        // service is stopping rather than stopped.
        let taken: Vec<Child> = lock(&self.children)
            .iter_mut()
            .filter_map(Option::take)
            .collect();
        let phase = (!taken.is_empty()).then(|| {
            self.phase.store(PHASE_STOPPING, Ordering::SeqCst);
            Phase(&self.phase)
        });
        for mut child in taken {
            self.stop_child(&mut child, graceful);
        }
        drop(phase);

        for worker in 0..self.workers {
            self.forget_pid(worker);
        }
        lock(&self.cpu_history).clear();
        Ok(self.info())
    }

    /// Stops one process: asked to close first when `graceful` and it holds
    /// state, killed if it won't (or that wasn't asked for).
    fn stop_child(&self, child: &mut Child, graceful: bool) {
        let stopped_cleanly = graceful
            && self.is_stateful()
            && self.request_shutdown(child.id())
            && wait_for_exit(child, GRACEFUL_SHUTDOWN_TIMEOUT);

        if !stopped_cleanly {
            if graceful && self.is_stateful() {
                log::warn!(
                    "{} did not shut down cleanly in {}s - force-killing it",
                    self.id,
                    GRACEFUL_SHUTDOWN_TIMEOUT.as_secs()
                );
            }
            kill_process_tree(child.id());
        }
        let _ = child.wait();
    }

    /// Waits until a dev server answers on its port, or says why it won't.
    ///
    /// Not [`wait_until_accepting`]: a dev server that came up on a port of
    /// its own choosing would otherwise be waited on for minutes, when the
    /// answer — "it's on :3001, not :20128" — is there as soon as it listens.
    fn wait_for_dev_server(&self, child: &mut Child, spec: &DevSpec) -> Result<(), StartFailure> {
        let started = Instant::now();
        // A `fixed` app owns its port, so a different one is a wrong guess
        // to report at once; any other mode was told the port, and a server
        // still compiling may listen on a helper port first.
        let wrong_port_after = match spec.port_mode {
            PortMode::Fixed => DEV_WRONG_PORT_FIXED,
            _ => DEV_WRONG_PORT_TOLD,
        };
        let mut next_tree_check = started + wrong_port_after;
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    return Err(self.diagnose(format!("it exited ({status})"), spec));
                }
                Err(err) => {
                    return Err(StartFailure::plain(format!("couldn't check on it: {err}")))
                }
                Ok(None) => {}
            }
            if dev_server_answers(spec.port) {
                return Ok(());
            }

            let now = Instant::now();
            if now >= next_tree_check {
                let held = ports::ports_held_by_tree(child.id());
                if !held.is_empty() && !held.contains(&spec.port) {
                    return Err(StartFailure::wrong_port(held, spec.port));
                }
                next_tree_check = now + Duration::from_secs(3);
            }
            if started.elapsed() >= DEV_READY_MAX_TIMEOUT {
                return Err(self.diagnose(
                    format!(
                        "nothing answered on :{} after {}s",
                        spec.port,
                        DEV_READY_MAX_TIMEOUT.as_secs()
                    ),
                    spec,
                ));
            }
            if self.output.quiet_for() >= DEV_READY_QUIET_TIMEOUT {
                return Err(self.diagnose(
                    format!(
                        "no output and nothing on :{} for {}s",
                        spec.port,
                        DEV_READY_QUIET_TIMEOUT.as_secs()
                    ),
                    spec,
                ));
            }
            std::thread::sleep(READY_POLL_INTERVAL);
        }
    }

    /// `what` happened to a dev server, read against what it said before —
    /// see `dev_server_failure::diagnose`.
    fn diagnose(&self, what: String, spec: &DevSpec) -> StartFailure {
        let said: Vec<String> = self
            .logs
            .after(Some(&self.id), self.spawn_seq.load(Ordering::SeqCst))
            .into_iter()
            .filter(|line| !line.text.trim().is_empty())
            .map(|line| line.text)
            .collect();
        let lines = &said[said.len().saturating_sub(TAIL_LINES)..];
        dev_server_failure::diagnose(what, lines, &spec.dir, spec.package_manager)
    }

    /// How [`wait_until_accepting`] tells a just-spawned database is ready.
    fn readiness(&self) -> Box<dyn Fn() -> bool> {
        let port = self.current_port();
        match self.launch {
            Launch::Postgres => {
                let exe = self.resolved_exe();
                Box::new(move || exe.as_ref().is_ok_and(|exe| postgres::is_ready(exe, port)))
            }
            // Listening isn't enough: while it reads `dump.rdb` back in,
            // every command is answered with `-LOADING`.
            Launch::Redis => Box::new(move || redis::is_ready(port)),
            _ => Box::new(move || std::net::TcpStream::connect(("127.0.0.1", port)).is_ok()),
        }
    }

    /// Asks the database running as `pid` to shut down cleanly; whether the
    /// request was accepted. `false` for every other service, which has
    /// nothing to flush.
    fn request_shutdown(&self, pid: u32) -> bool {
        let Ok(exe) = self.resolved_exe() else {
            return false;
        };
        match self.launch {
            Launch::Database => request_graceful_shutdown(&exe, pid, self.current_port()),
            // The active version's data directory — which is the running
            // one's, because switching versions stops the service first
            // (`postgres::switch_active`).
            Launch::Postgres => postgres::data_dir(&postgres::active_id())
                .is_ok_and(|dir| postgres::request_shutdown(&exe, &dir)),
            Launch::Redis => redis::request_shutdown(self.current_port()),
            _ => false,
        }
    }

    /// Spawns one worker on its own port and records its PID.
    fn spawn_worker(&self, worker: u16) -> Result<Child, AppError> {
        let mut cmd = self.command(self.worker_port(worker))?;
        let mut child = cmd.spawn().map_err(|e| AppError::ProcessSpawnFailed {
            name: self.name.to_string(),
            reason: e.to_string(),
        })?;
        // The quiet timeout in `wait_until_accepting` counts from here until
        // the first line of output arrives.
        self.output.touch();
        self.spawn_seq.store(self.logs.last_seq(), Ordering::SeqCst);
        *lock(&self.start_failure) = None;

        // A pooled PHP service's folder (`data/php-<version>`) is never created
        // by anything else, and without it this write fails silently — which
        // leaves `reap_orphan` blind to that instance after a crash.
        if let Ok(path) = pid_file_path(&self.id, worker) {
            if let Some(dir) = path.parent() {
                let _ = fs::create_dir_all(dir);
            }
            let _ = fs::write(&path, child.id().to_string());
        }

        self.spawn_log_readers(&mut child);
        Ok(child)
    }

    /// Kills workers a start spawned but won't keep, and forgets their PIDs.
    fn discard(&self, spawned: Vec<(u16, Child)>) {
        for (worker, mut child) in spawned {
            kill_process_tree(child.id());
            let _ = child.wait();
            self.forget_pid(worker);
        }
    }

    /// Like [`Self::discard`], but each one still running is asked to shut
    /// down cleanly before it is killed.
    fn abandon(&self, spawned: Vec<(u16, Child)>) {
        for (worker, mut child) in spawned {
            self.stop_child(&mut child, true);
            self.forget_pid(worker);
        }
    }

    fn forget_pid(&self, worker: u16) {
        if let Ok(path) = pid_file_path(&self.id, worker) {
            let _ = fs::remove_file(&path);
        }
    }
}

impl ProcessService {
    /// Cleans up a leftover instance of this exact service from a previous
    /// Rezure run — see [`pid_file_path`] for why this can happen. Only
    /// acts when the recorded PID is *still alive and still running this
    /// service's own binary*; a dead PID (clean shutdown) or one recycled
    /// by an unrelated process is left completely alone, since a stale
    /// record is the only thing this can verify — it's never treated as
    /// license to kill whatever happens to be using the port.
    fn reap_orphan(&self, worker: u16) -> Result<(), AppError> {
        let pid_path = pid_file_path(&self.id, worker)?;
        let Ok(recorded) = fs::read_to_string(&pid_path) else {
            return Ok(());
        };
        // Whatever happens next, this record is about to be superseded by
        // either a fresh start or a confirmed-dead entry — never left
        // pointing at a PID that's no longer meaningful.
        let _ = fs::remove_file(&pid_path);

        let Ok(pid) = recorded.trim().parse::<u32>() else {
            return Ok(());
        };

        let expected_exe = self.resolved_exe()?;
        let sys_pid = Pid::from_u32(pid);
        let is_ours = {
            let mut sys = lock(&self.sys);
            sys.refresh_processes_specifics(
                ProcessesToUpdate::Some(&[sys_pid]),
                true,
                ProcessRefreshKind::nothing()
                    .with_exe(UpdateKind::Always)
                    .with_cwd(UpdateKind::Always),
            );
            let process = sys.process(sys_pid);
            let same_exe = process
                .and_then(|p| p.exe())
                .is_some_and(|exe| exe == expected_exe);
            match &self.launch {
                // A dev server runs as `cmd.exe`, which every terminal on
                // the machine is too — so it's only ours when it's also
                // sitting in this project's folder.
                Launch::DevServer(spec) => {
                    same_exe
                        && process.and_then(|p| p.cwd()).is_some_and(|cwd| {
                            links::same_path(
                                &cwd.display().to_string(),
                                &spec.dir.display().to_string(),
                            )
                        })
                }
                _ => same_exe,
            }
        };

        if is_ours {
            kill_process_tree(pid);
            self.wait_for_ports_released(worker);
        }
        Ok(())
    }

    /// Waits, briefly, until every port `worker` binds can be bound again.
    ///
    /// `taskkill` returns before Windows has torn down a killed process's
    /// sockets. Checking straight after it, the port still refuses a bind
    /// while `netstat` already lists no listener, so the start failed with a
    /// bare `PortInUse` naming nobody and offering nothing to stop. That is
    /// what a start after an update hit, with the old services orphaned.
    /// Bounded like `ports::reclaim`'s wait; a port still taken after it is
    /// left to `ensure_port_available` to report.
    ///
    /// A dev server also waits for `netstat` to list nobody: one on `::1`
    /// only doesn't block the IPv4 bind, but the start's own holder check
    /// would still see it while its socket is torn down.
    fn wait_for_ports_released(&self, worker: u16) {
        let ports = self.ports_for(worker);
        let dev_server = matches!(self.launch, Launch::DevServer(_));
        for _ in 0..25 {
            let released = ports.iter().all(|&port| {
                TcpListener::bind((self.bind_addr(), port)).is_ok()
                    && (!dev_server || ports::holder(port).is_none())
            });
            if released {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// Terminates `pid` and every process it spawned. Plain `Child::kill()`
/// only signals the one process it tracks — Windows has no `fork()`, so
/// nginx's worker (and anything the worker itself spawns) is a genuinely
/// separate PID that a single `TerminateProcess` call never reaches,
/// leaving it running and still holding the port. `taskkill /T` walks and
/// kills the whole tree; falling back to a plain kill covers the rare case
/// where `taskkill.exe` isn't reachable.
pub(super) fn kill_process_tree(pid: u32) {
    let tree_killed = Command::new("taskkill")
        .args(["/T", "/F", "/PID", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .hidden()
        .status()
        .map(|status| status.success())
        .unwrap_or(false);

    if !tree_killed {
        // Best-effort fallback — still better than leaving it running.
        let _ = Command::new("taskkill")
            .args(["/F", "/PID", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .hidden()
            .status();
    }
}

/// The services Rezure actually manages — one per downloadable package in
/// `binaries::MANIFEST`. Panics only if that manifest and these hardcoded
/// ids drift apart, which `tests::every_service_matches_the_manifest`
/// catches at build time.
///
/// Every service keeps its output in `logs`, the buffers the app manages,
/// and each line is then sent to the frontend as [`LOG_EVENT`].
pub fn real_services(app: AppHandle, logs: Logs) -> ServiceManager {
    let log_app = app.clone();
    let dev_app = app.clone();
    let sink: LogSink = Arc::new(move |line: &LogLine| {
        if let Err(err) = log_app.emit(LOG_EVENT, line) {
            log::warn!("failed to emit service log line: {err}");
        }
    });

    let crash_sink: CrashSink = Arc::new(move |service_id| {
        // Reported whether or not the user wants a notification — that
        // setting is about interrupting them, not about the crash counting.
        // On its own thread because this can fire from inside `list()`,
        // whose caller may be holding the database lock `record` needs.
        let telemetry_app = app.clone();
        let crashed = service_id.to_string();
        std::thread::spawn(move || super::telemetry::record_crash(&telemetry_app, &crashed));

        // Looked up lazily (rather than at construction) since
        // `SettingsState` isn't managed yet at the point `real_services` is
        // called from `lib.rs`'s `setup()` — by the time a crash can
        // actually happen the app is fully up.
        let Some(settings) = app.try_state::<crate::config::settings::SettingsState>() else {
            return;
        };
        if !lock(&settings.0).notify_on_crash {
            return;
        }
        let name: String = match service_id {
            "nginx" => "Nginx".to_string(),
            "php" => "PHP".to_string(),
            "mariadb" => "Database".to_string(),
            "mailpit" => "Mailpit".to_string(),
            postgres::SERVICE_ID => postgres::SERVICE_NAME.to_string(),
            redis::SERVICE_ID => redis::SERVICE_NAME.to_string(),
            other => match other.strip_prefix("php-") {
                Some(version) => format!("PHP {version}"),
                None => other.to_string(),
            },
        };
        use tauri_plugin_notification::NotificationExt;
        if let Err(err) = app
            .notification()
            .builder()
            .title("Rezure")
            .body(format!("{name} stopped unexpectedly"))
            .show()
        {
            log::warn!("failed to show crash notification for {service_id}: {err}");
        }
    });

    // Kept for the PHP pool factory below — every pinned instance gets the
    // same log/crash wiring as the default "php" service.
    let php_pool_sink = sink.clone();
    let php_pool_crash_sink = crash_sink.clone();
    let sink_for_dev = sink.clone();

    // Registration order is only the order the Services page lists them in:
    // nothing starts or stops in this order (Start all runs them
    // concurrently), and pinned `php-<version>` pools are appended after.
    let services: Vec<ServiceHandle> = vec![
        Arc::new(
            ProcessService::nginx(sink.clone())
                .expect("nginx must be in binaries::MANIFEST")
                .with_crash_sink(crash_sink.clone())
                .with_logs(logs.clone()),
        ),
        Arc::new(
            ProcessService::mariadb(sink.clone())
                .expect("mariadb must be in binaries::MANIFEST")
                .with_crash_sink(crash_sink.clone())
                .with_logs(logs.clone()),
        ),
        Arc::new(
            ProcessService::php(sink.clone())
                .expect("php must be in binaries::MANIFEST")
                .with_crash_sink(crash_sink.clone())
                .with_logs(logs.clone()),
        ),
        Arc::new(
            ProcessService::mailpit(sink.clone())
                .expect("mailpit must be in binaries::MANIFEST")
                .with_crash_sink(crash_sink.clone())
                .with_logs(logs.clone()),
        ),
        // Not a `ProcessService`: LocalDB runs its own process, which Rezure
        // starts and stops through `SqlLocalDB.exe` — see its module docs.
        Arc::new(super::mssql_localdb::LocalDbService),
        Arc::new(
            ProcessService::postgres(sink.clone())
                .with_crash_sink(crash_sink.clone())
                .with_logs(logs.clone()),
        ),
        Arc::new(
            ProcessService::redis(sink)
                .expect("redis must be in binaries::MANIFEST")
                .with_crash_sink(crash_sink)
                .with_logs(logs.clone()),
        ),
    ];

    let php_pool_logs = logs.clone();
    let php_factory: super::PhpPoolFactory = Arc::new(move |version, port| {
        Arc::new(
            ProcessService::php_pinned(version, port, php_pool_sink.clone())
                .with_crash_sink(php_pool_crash_sink.clone())
                .with_logs(php_pool_logs.clone()),
        )
    });

    // A dev server gets the notification but never telemetry: its id
    // carries the project's name, which isn't Rezure's to send anywhere.
    let dev_sink = sink_for_dev;
    let dev_crash_sink: CrashSink = Arc::new(move |service_id| {
        let Some(settings) = dev_app.try_state::<crate::config::settings::SettingsState>() else {
            return;
        };
        if !lock(&settings.0).notify_on_crash {
            return;
        }
        let project = dev_servers::project_id_of(service_id).unwrap_or(service_id);
        use tauri_plugin_notification::NotificationExt;
        if let Err(err) = dev_app
            .notification()
            .builder()
            .title("Rezure")
            .body(format!("The dev server for {project} stopped"))
            .show()
        {
            log::warn!("failed to show crash notification for {service_id}: {err}");
        }
    });
    let dev_factory: super::DevServerFactory = Arc::new(move |spec| {
        Arc::new(
            ProcessService::dev_server(spec, dev_sink.clone())
                .with_crash_sink(dev_crash_sink.clone())
                .with_logs(logs.clone()),
        )
    });

    ServiceManager::new(services)
        .with_php_factory(php_factory)
        .with_dev_factory(dev_factory)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::logs::Level;

    #[test]
    fn every_service_matches_the_manifest() {
        assert!(ProcessService::nginx(no_op_sink()).is_ok());
        assert!(ProcessService::php(no_op_sink()).is_ok());
        assert!(ProcessService::mariadb(no_op_sink()).is_ok());
        assert!(ProcessService::mailpit(no_op_sink()).is_ok());
        assert!(ProcessService::redis(no_op_sink()).is_ok());
    }

    /// Stateful like a database — waited on until it answers, asked to save
    /// and shut down rather than killed — on its own port, loopback only,
    /// and installable from its card.
    #[test]
    fn redis_is_stateful_loopback_only_and_its_card_can_install_it() {
        let service = ProcessService::redis(no_op_sink()).unwrap();
        let info = service.info();
        assert_eq!(info.id, redis::SERVICE_ID);
        assert_eq!(info.name, redis::SERVICE_NAME);
        assert_eq!(info.category, "Cache");
        assert_eq!(info.port, redis::PORT);
        assert_eq!(info.install_id.as_deref(), Some(redis::SERVICE_ID));
        assert_eq!(info.web_url, None);
        assert!(service.is_stateful());
        assert!(!service.restarts_on_crash());
        assert_eq!(service.bind_addr(), "127.0.0.1");
    }

    /// The real thing, against the installed Redis: start, a write, a clean
    /// stop that leaves `dump.rdb` behind, and a start that reads it back.
    /// On a port of its own, so a Redis or Memurai already on 6379 is left
    /// alone; `REZURE_HOME` pointed at a scratch folder keeps it out of the
    /// real home. Run with
    /// `cargo test --lib services::process::tests::redis_keeps_its_data_across_a_clean_restart -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn redis_keeps_its_data_across_a_clean_restart() {
        use std::io::Write as _;

        const TEST_PORT: u16 = 16399;

        fn send(args: &[&str]) -> String {
            let mut stream = TcpStream::connect(("127.0.0.1", TEST_PORT)).unwrap();
            let mut req = format!("*{}\r\n", args.len());
            for arg in args {
                req.push_str(&format!("${}\r\n{arg}\r\n", arg.len()));
            }
            stream.write_all(req.as_bytes()).unwrap();
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line.starts_with('$') && !line.starts_with("$-1") {
                line.clear();
                reader.read_line(&mut line).unwrap();
            }
            line.trim_end().to_string()
        }

        let mut service =
            ProcessService::redis(Arc::new(|line: &LogLine| println!("  | {}", line.text)))
                .unwrap();
        service.port = TEST_PORT;
        assert_eq!(service.start().unwrap().status, ServiceStatus::Running);
        assert_eq!(send(&["SET", "rezure:test", "kept"]), "+OK");
        // Horizon runs everything through Lua.
        assert_eq!(send(&["EVAL", "return 'lua'", "0"]), "lua");

        let dump = runtime_dir(redis::SERVICE_ID).unwrap().join("dump.rdb");
        let _ = fs::remove_file(&dump);
        assert_eq!(service.stop().unwrap().status, ServiceStatus::Stopped);
        assert!(dump.is_file(), "SHUTDOWN SAVE writes the snapshot");

        service.start().unwrap();
        assert_eq!(send(&["GET", "rezure:test"]), "kept");
        send(&["DEL", "rezure:test"]);
        service.stop().unwrap();
    }

    /// The real thing, against whichever PostgreSQL is active: bootstrap (on
    /// a first start), start, sign in as `root`, then a clean stop — the
    /// server removes its `postmaster.pid` only on a shutdown it finished
    /// itself, never when killed. Run with
    /// `cargo test --lib services::process::tests::postgres_starts_and_stops_cleanly -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn postgres_starts_and_stops_cleanly() {
        let service =
            ProcessService::postgres(Arc::new(|line: &LogLine| println!("  | {}", line.text)));
        let info = service.start().unwrap();
        assert_eq!(info.status, ServiceStatus::Running);

        let psql = postgres::active_tool(postgres::CLIENT_EXE).unwrap();
        let output = Command::new(psql)
            .args(["-X", "-w", "-A", "-t", "-h", "127.0.0.1", "-p", "5432"])
            .args(["-U", postgres::APP_ROLE, "-d", postgres::MAINTENANCE_DB])
            .args(["-c", "SELECT current_user || ' ' || pg_encoding_to_char(encoding) FROM pg_database WHERE datname = 'postgres'"])
            .output()
            .unwrap();
        let answer = String::from_utf8_lossy(&output.stdout).trim().to_string();
        println!("signed in as: {answer}");
        assert_eq!(
            answer,
            "root UTF8",
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );

        let data_dir = postgres::data_dir(&postgres::active_id()).unwrap();
        assert!(data_dir.join("postmaster.pid").is_file());
        let stopped = std::time::Instant::now();
        let info = service.stop().unwrap();
        println!("stopped in {:?}", stopped.elapsed());
        assert_eq!(info.status, ServiceStatus::Stopped);
        assert!(
            !data_dir.join("postmaster.pid").exists(),
            "a clean shutdown removes postmaster.pid; a kill leaves it"
        );
    }

    /// Switching versions with the server running moves it across: a clean
    /// stop on the old major's data, a start on the new one's. Needs two
    /// versions installed. Run with
    /// `cargo test --lib services::process::tests::postgres_switch_moves_a_running_server -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn postgres_switch_moves_a_running_server() {
        let versions = postgres::list();
        assert!(versions.len() >= 2, "install two PostgreSQL versions first");
        let (from, to) = (versions[0].version.clone(), versions[1].version.clone());
        postgres::set_active(&from).unwrap();

        let manager = ServiceManager::new(vec![
            Arc::new(ProcessService::postgres(no_op_sink())) as ServiceHandle
        ]);
        let service = manager.find(postgres::SERVICE_ID).unwrap();
        service.start().unwrap();
        let old_data = postgres::data_dir(&from).unwrap();
        assert!(old_data.join("postmaster.pid").is_file());

        let (ctx, _) = crate::services::ctx::Ctx::for_test(manager.clone());
        postgres::switch_active(&ctx, &to, crate::services::activity::Actor::Ui).unwrap();
        let info = service.info();
        println!("{from} -> {}: {:?}", info.version, info.status);
        assert_eq!(
            (info.version.as_str(), info.status),
            (to.as_str(), ServiceStatus::Running)
        );
        assert!(
            !old_data.join("postmaster.pid").exists(),
            "the old server shut down cleanly"
        );
        assert!(postgres::data_dir(&to)
            .unwrap()
            .join("postmaster.pid")
            .is_file());

        service.stop().unwrap();
        postgres::set_active(&from).unwrap();
    }

    /// A database like MariaDB — waited on, shut down cleanly — but one its
    /// own card can install, on PostgreSQL's own port.
    #[test]
    fn postgres_is_a_database_its_card_can_install() {
        let service = ProcessService::postgres(no_op_sink());
        let info = service.info();
        assert_eq!(info.id, postgres::SERVICE_ID);
        assert_eq!(info.category, "Database");
        assert_eq!(info.port, postgres::PORT);
        assert_eq!(info.install_id.as_deref(), Some(postgres::SERVICE_ID));
        assert!(service.is_stateful());
        assert!(!service.restarts_on_crash());
        assert_eq!(service.bind_addr(), "127.0.0.1");
    }

    /// Both listeners are reported, so a conflict on the web UI's port is
    /// traced as readily as one on SMTP's, and the UI's address is handed
    /// out for the Open button.
    #[test]
    fn mailpit_reports_both_ports_its_web_ui_and_how_to_install_it() {
        let info = ProcessService::mailpit(no_op_sink()).unwrap().info();

        assert_eq!(info.id, "mailpit");
        assert_eq!(info.port, MAILPIT_SMTP_PORT);
        assert_eq!(info.ports, vec![MAILPIT_SMTP_PORT, MAILPIT_WEB_PORT]);
        assert_eq!(info.web_url.as_deref(), Some("http://127.0.0.1:8025"));
        assert_eq!(info.install_id.as_deref(), Some("mailpit"));
        assert_eq!(info.workers, None);
    }

    #[test]
    fn only_services_one_download_makes_startable_offer_an_install() {
        assert_eq!(
            ProcessService::nginx(no_op_sink())
                .unwrap()
                .info()
                .install_id
                .as_deref(),
            Some("nginx")
        );
        assert_eq!(
            ProcessService::php(no_op_sink()).unwrap().info().install_id,
            None
        );
        assert_eq!(
            ProcessService::mariadb(no_op_sink())
                .unwrap()
                .info()
                .install_id,
            None
        );
    }

    #[test]
    fn a_php_services_ports_are_its_workers_ports() {
        let info = ProcessService::php(no_op_sink()).unwrap().info();
        let expected: Vec<u16> = php_pool::worker_ports(php_pool::DEFAULT_BASE_PORT).collect();
        assert_eq!(info.ports, expected);
        assert_eq!(info.web_url, None);
    }

    /// A pooled instance never fails to construct — the caller already
    /// confirmed the version is installed — and reports its own pinned
    /// version and port rather than whatever's globally active.
    #[test]
    fn a_pinned_php_instance_reports_its_own_version_and_port() {
        let service = ProcessService::php_pinned("8.3.0", php_pool::BASE_PORT, no_op_sink());
        let info = service.info();

        assert_eq!(info.id, "php-8.3.0");
        assert_eq!(info.name, "PHP 8.3.0");
        assert_eq!(info.version, "8.3.0");
        assert_eq!(info.port, php_pool::BASE_PORT);
        assert_eq!(info.status, ServiceStatus::Stopped);
    }

    #[test]
    fn php_reports_its_worker_count_and_single_process_services_dont() {
        let php = ProcessService::php(no_op_sink()).unwrap().info();
        assert_eq!(php.port, php_pool::DEFAULT_BASE_PORT);
        assert_eq!(
            php.workers,
            Some(WorkerCount {
                running: 0,
                total: php_pool::WORKERS_PER_VERSION
            })
        );

        assert_eq!(
            ProcessService::nginx(no_op_sink()).unwrap().info().workers,
            None
        );
        assert_eq!(
            ProcessService::mariadb(no_op_sink())
                .unwrap()
                .info()
                .workers,
            None
        );
    }

    #[test]
    fn each_worker_binds_the_next_port_in_its_block() {
        let service = ProcessService::php_pinned("8.3.0", php_pool::BASE_PORT, no_op_sink());
        let ports: Vec<u16> = (0..service.workers)
            .map(|w| service.worker_port(w))
            .collect();
        let expected: Vec<u16> = php_pool::worker_ports(php_pool::BASE_PORT).collect();
        assert_eq!(ports, expected);
    }

    /// The first worker keeps the file name every build before workers
    /// wrote, so an orphan left by one is still recognized and reaped.
    #[test]
    fn the_first_workers_pid_file_keeps_the_legacy_name() {
        let first = pid_file_path("php", 0).unwrap();
        assert!(first.ends_with("service.pid"));
        let second = pid_file_path("php", 1).unwrap();
        assert!(second.ends_with("service-1.pid"));
        assert_eq!(first.parent(), second.parent());
    }

    #[test]
    fn a_freshly_constructed_service_reports_stopped() {
        let service = ProcessService::nginx(no_op_sink()).unwrap();
        let info = service.info();

        assert_eq!(info.id, "nginx");
        assert_eq!(info.status, ServiceStatus::Stopped);
        assert_eq!(info.cpu_percent, None);
        assert!(info.cpu_history.is_empty());
    }

    #[test]
    fn stopping_a_service_that_never_started_is_a_harmless_no_op() {
        let service = ProcessService::mariadb(no_op_sink()).unwrap();
        let info = service.stop().unwrap();
        assert_eq!(info.status, ServiceStatus::Stopped);
    }

    /// Force stop has to be safe to call when there's nothing running — the
    /// menu offering it can race with the process exiting on its own.
    #[test]
    fn force_stopping_a_service_that_never_started_is_a_harmless_no_op() {
        for service in [
            ProcessService::mariadb(no_op_sink()).unwrap(),
            ProcessService::nginx(no_op_sink()).unwrap(),
        ] {
            let info = service.force_stop().unwrap();
            assert_eq!(info.status, ServiceStatus::Stopped);
        }
    }

    /// Force stop must not consult the graceful path at all. Proven
    /// indirectly but meaningfully: it returns promptly even for the
    /// database, whose `stop` would otherwise be willing to wait
    /// [`GRACEFUL_SHUTDOWN_TIMEOUT`] before giving up.
    #[test]
    fn force_stop_never_waits_on_a_shutdown_timeout() {
        let service = ProcessService::mariadb(no_op_sink()).unwrap();
        let started = Instant::now();
        service.force_stop().unwrap();
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "force stop should be immediate, took {:?}",
            started.elapsed()
        );
    }

    fn test_limits() -> ReadyLimits {
        ReadyLimits {
            quiet: Duration::from_millis(150),
            max: Duration::from_secs(5),
            poll: Duration::from_millis(10),
        }
    }

    /// The bug behind "start it a second time and it works": a server busy
    /// recovering a large datadir was killed at a fixed deadline. As long as
    /// it keeps writing output it must be waited on.
    #[test]
    fn a_server_that_keeps_logging_is_waited_on_past_the_quiet_limit() {
        let output = OutputClock::default();
        output.touch();
        let started = Instant::now();
        let ready_after = Duration::from_millis(500);
        let logger = output.clone();
        let result = wait_for_readiness(
            || Ok(None),
            move || {
                logger.touch();
                started.elapsed() >= ready_after
            },
            &output,
            test_limits(),
        );
        assert_eq!(result, Ok(()));
    }

    #[test]
    fn a_silent_server_is_given_up_on_without_being_called_dead() {
        let output = OutputClock::default();
        output.touch();
        let result = wait_for_readiness(|| Ok(None), || false, &output, test_limits());
        assert_eq!(result, Err(NotReady::Quiet));
        assert!(NotReady::Quiet.still_running());
    }

    #[test]
    fn a_chatty_server_still_has_an_outer_limit() {
        let output = OutputClock::default();
        let logger = output.clone();
        let limits = ReadyLimits {
            max: Duration::from_millis(300),
            ..test_limits()
        };
        let result = wait_for_readiness(
            || Ok(None),
            move || {
                logger.touch();
                false
            },
            &output,
            limits,
        );
        assert_eq!(result, Err(NotReady::TooLong));
    }

    #[test]
    fn a_server_that_exits_is_reported_at_once() {
        let output = OutputClock::default();
        output.touch();
        let started = Instant::now();
        let result = wait_for_readiness(
            || Ok(Some("exit code: 1".to_string())),
            || false,
            &output,
            test_limits(),
        );
        let Err(not_ready) = result else {
            panic!("an exited server can't be ready");
        };
        assert!(!not_ready.still_running());
        assert!(not_ready.reason().contains("exit code: 1"));
        assert!(started.elapsed() < Duration::from_millis(100));
    }

    #[test]
    fn a_service_mid_start_reports_starting_and_refuses_a_second_start() {
        let service = ProcessService::mariadb(no_op_sink()).unwrap();
        let phase = Phase::try_enter(&service.phase, PHASE_STARTING).unwrap();
        assert_eq!(service.info().status, ServiceStatus::Starting);
        assert!(Phase::try_enter(&service.phase, PHASE_STARTING).is_none());
        assert_eq!(service.start().unwrap().status, ServiceStatus::Starting);
        drop(phase);
        assert_eq!(service.info().status, ServiceStatus::Stopped);
    }

    #[test]
    fn a_port_already_bound_is_reported_before_spawning() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();

        let err = ensure_port_available("127.0.0.1", port, "Test").unwrap_err();
        // Either variant is correct: `PortInUseBy` when the holder could be
        // identified (the useful case, and what this test process itself
        // produces), `PortInUse` when it couldn't.
        assert!(
            matches!(err, AppError::PortInUse { port: p, .. } if p == port)
                || matches!(err, AppError::PortInUseBy { port: p, .. } if p == port),
            "got: {err}"
        );

        drop(listener);
        ensure_port_available("127.0.0.1", port, "Test")
            .expect("port must be free once the listener drops");
    }

    #[test]
    fn reap_orphan_is_a_no_op_when_theres_no_recorded_pid() {
        let service = ProcessService::mariadb(no_op_sink()).unwrap();
        let pid_path = pid_file_path(&service.id, 0).unwrap();
        let _ = fs::remove_file(&pid_path);

        assert!(service.reap_orphan(0).is_ok());
    }

    #[test]
    fn reap_orphan_leaves_a_live_pid_alone_when_its_not_this_services_binary() {
        let service = ProcessService::nginx(no_op_sink()).unwrap();
        let pid_path = pid_file_path(&service.id, 0).unwrap();
        fs::create_dir_all(pid_path.parent().unwrap()).unwrap();
        // The current test process is guaranteed alive, but it's the test
        // binary, not nginx.exe — reap_orphan must recognize the mismatch
        // and leave it running rather than killing an unrelated process.
        fs::write(&pid_path, std::process::id().to_string()).unwrap();

        service.reap_orphan(0).unwrap();

        assert!(
            !pid_path.exists(),
            "a resolved record - match or not - must not be left pointing at a stale pid"
        );
        assert!(
            sysinfo::System::new_all()
                .process(Pid::from_u32(std::process::id()))
                .is_some(),
            "the current process must still be running"
        );
    }

    /// Real spawn/stop against the actual downloaded binary — not run by
    /// default since it needs the package installed first (via the
    /// Binaries panel, or `binaries::install`) and takes a few seconds.
    /// Run explicitly with:
    /// `cargo test --lib services::process::tests::start_and_stop_a_real_mariadb -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn start_and_stop_a_real_mariadb() {
        let received = Arc::new(Mutex::new(Vec::new()));
        let recorded = received.clone();
        let sink: LogSink = Arc::new(move |line: &LogLine| {
            recorded.lock().unwrap().push(line.text.clone());
        });

        let service = ProcessService::mariadb(sink).unwrap();

        let started = service
            .start()
            .expect("mariadb must be installed to run this test");
        assert_eq!(started.status, ServiceStatus::Running);
        assert!(started.cpu_history.is_empty() || started.cpu_percent.is_some());

        // mysqld logs its startup sequence to stderr — give the reader
        // thread a moment to catch at least one line.
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert!(
            !received.lock().unwrap().is_empty(),
            "expected at least one log line from mysqld's startup"
        );

        let stopped = service.stop().unwrap();
        assert_eq!(stopped.status, ServiceStatus::Stopped);
    }

    /// Same as `start_and_stop_a_real_mariadb`, for nginx. Run with:
    /// `cargo test --lib services::process::tests::start_and_stop_a_real_nginx -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn start_and_stop_a_real_nginx() {
        let service = ProcessService::nginx(no_op_sink()).unwrap();

        let started = service
            .start()
            .expect("nginx must be installed to run this test");
        assert_eq!(started.status, ServiceStatus::Running);

        let stopped = service.stop().unwrap();
        assert_eq!(stopped.status, ServiceStatus::Stopped);

        // nginx on Windows spawns a real worker *process* (no `fork()`),
        // which a plain `TerminateProcess` on just the master never
        // reaches — this regression-tests `kill_process_tree` actually
        // takes the whole tree down, not just the master.
        std::thread::sleep(std::time::Duration::from_millis(300));
        let leftover = Command::new("tasklist")
            .args(["/FI", "IMAGENAME eq nginx.exe", "/NH"])
            .output()
            .map(|out| String::from_utf8_lossy(&out.stdout).contains("nginx.exe"))
            .unwrap_or(false);
        assert!(!leftover, "a worker process survived stop()");
    }

    /// Same as `start_and_stop_a_real_mariadb`, for `php-cgi`'s FastCGI
    /// mode. Run with:
    /// `cargo test --lib services::process::tests::start_and_stop_a_real_php -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn start_and_stop_a_real_php() {
        let service = ProcessService::php(no_op_sink()).unwrap();

        let started = service
            .start()
            .expect("php must be installed to run this test");
        assert_eq!(started.status, ServiceStatus::Running);

        let stopped = service.stop().unwrap();
        assert_eq!(stopped.status, ServiceStatus::Stopped);
    }

    /// The reload path in one assertion, with no processes involved: the
    /// binary a spawn *would* use has to follow the active version, and be
    /// that version's own `php-cgi.exe`.
    ///
    /// This is what makes the Switch page's auto-reload work at all — the
    /// restart only lands on the new version because `resolved_exe`
    /// re-resolves at spawn time instead of caching a path. Runs anywhere,
    /// so it guards that property on every `cargo test`.
    #[test]
    fn the_binary_a_spawn_would_use_follows_the_active_php_version() {
        use crate::services::php;

        let installed = php::installed();
        if installed.len() < 2 {
            // Nothing to switch between on this machine; the assertions
            // below would be vacuous rather than wrong.
            return;
        }

        let original_active = php::active_id();
        let service = ProcessService::php(no_op_sink()).unwrap();

        for runtime in &installed {
            php::set_active(&runtime.version).unwrap();

            let exe = service.resolved_exe().unwrap();
            assert!(
                exe.ends_with("php-cgi.exe"),
                "php runs as php-cgi, got {}",
                exe.display()
            );
            assert!(
                exe.starts_with(&runtime.dir),
                "after switching to {}, the spawn should resolve inside {} - got {}",
                runtime.version,
                runtime.dir.display(),
                exe.display()
            );
        }

        php::set_active(&original_active).unwrap();
    }

    /// Switches the active PHP version *while the service is running* and
    /// confirms the actual spawned process — not just what the code claims
    /// — moved to the new version's own `php-cgi.exe`.
    ///
    /// This is the mechanism behind the Switch page's auto-reload:
    /// `runtime::switch_active` does exactly this pair (activate, then
    /// `restart`) when the service is up. Needs at least
    /// two installed PHP versions. Run with:
    /// `cargo test --lib services::process::tests::switching_php_version_reloads_onto_the_new_binary -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn switching_php_version_reloads_onto_the_new_binary() {
        use crate::services::php;

        let installed = php::installed();
        assert!(
            installed.len() >= 2,
            "need at least 2 installed PHP versions to run this test, found {}",
            installed.len()
        );

        // Rezure itself holds these ports whenever PHP is running, and this
        // test needs to spawn its own — say so plainly instead of failing
        // later with a bare PortInUse.
        for port in php_pool::worker_ports(php_pool::DEFAULT_BASE_PORT) {
            assert!(
                std::net::TcpListener::bind(("127.0.0.1", port)).is_ok(),
                "port {port} is busy - stop PHP in Rezure before running this test"
            );
        }

        let original_active = php::active_id();
        let service = ProcessService::php(no_op_sink()).unwrap();

        // Start on the first version, then switch to each of the others
        // without stopping first — the restart is what has to move it.
        php::set_active(&installed[0].version).unwrap();
        service.start().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(400));
        assert!(
            running_php_cgi_path().contains(&installed[0].version),
            "expected the service to start on {}, got: {}",
            installed[0].version,
            running_php_cgi_path()
        );

        for runtime in installed.iter().skip(1) {
            php::set_active(&runtime.version).unwrap();
            service.restart().unwrap();
            std::thread::sleep(std::time::Duration::from_millis(400));

            let running = running_php_cgi_path();
            println!("switched to {} -> {}", runtime.version, running.trim());
            assert!(
                running.contains(&runtime.version),
                "after switching to {} the running php-cgi should be under it, got: {running}",
                runtime.version
            );
        }

        service.stop().unwrap();
        php::set_active(&original_active).unwrap();
    }

    /// Real Mailpit, end to end: starts on both ports, accepts a message over
    /// plain SMTP exactly as a Laravel app would send one (with credentials
    /// it has no reason to know), and shows it through its own API. Runs
    /// under its own id and spare ports, so it can't touch a Mailpit that
    /// Rezure itself is running. Needs Mailpit installed. Run with:
    /// `cargo test --lib services::process::tests::a_real_mailpit_catches_a_message -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn a_real_mailpit_catches_a_message() {
        use std::io::Write as _;

        let mut service = ProcessService::mailpit(no_op_sink()).unwrap();
        service.id = "mailpit-catch-test".to_string();
        service.port = 11025;
        service.web_port = Some(18025);
        let _ = fs::remove_dir_all(runtime_dir(&service.id).unwrap());

        let started = service.start().expect("mailpit must be installed");
        assert_eq!(started.status, ServiceStatus::Running);
        std::thread::sleep(Duration::from_millis(800));

        let mut smtp = std::net::TcpStream::connect(("127.0.0.1", 11025)).unwrap();
        smtp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut reader = BufReader::new(smtp.try_clone().unwrap());
        let mut line = String::new();
        let mut expect = |reader: &mut BufReader<std::net::TcpStream>, code: &str| {
            // Multi-line replies ("250-...") end with a "250 " line.
            loop {
                line.clear();
                reader.read_line(&mut line).unwrap();
                assert!(line.starts_with(code), "expected {code}, got: {line}");
                if line.as_bytes().get(3) == Some(&b' ') {
                    break;
                }
            }
        };
        expect(&mut reader, "220");
        for (command, code) in [
            ("EHLO rezure.test\r\n", "250"),
            // "user" / "secret" in base64 — any credentials must be accepted.
            ("AUTH PLAIN AHVzZXIAc2VjcmV0\r\n", "235"),
            ("MAIL FROM:<app@rezure.test>\r\n", "250"),
            ("RCPT TO:<someone@example.com>\r\n", "250"),
            ("DATA\r\n", "354"),
            (
                "Subject: Reset your password\r\n\r\nClick the link.\r\n.\r\n",
                "250",
            ),
            ("QUIT\r\n", "221"),
        ] {
            smtp.write_all(command.as_bytes()).unwrap();
            expect(&mut reader, code);
        }

        let body = Command::new("curl")
            .args(["-s", "http://127.0.0.1:18025/api/v1/messages"])
            .output()
            .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
            .unwrap();
        println!("{body}");

        service.stop().unwrap();
        let db_written = runtime_dir(&service.id)
            .unwrap()
            .join("mailpit.db")
            .is_file();
        let _ = fs::remove_dir_all(runtime_dir(&service.id).unwrap());

        assert!(
            body.contains("Reset your password"),
            "the message should be listed"
        );
        assert!(db_written, "mail should persist in Rezure's data folder");
    }

    /// Every worker really binds its own port, a worker killed from outside
    /// marks the service crashed without taking it down, and a start brings
    /// back only that worker — the survivors keep their PIDs. This is the
    /// supervisor's heal path, against real `php-cgi` processes.
    ///
    /// Runs under its own service id and a port block no real instance uses,
    /// so it can't reap or collide with a PHP that Rezure itself is running.
    /// Run with:
    /// `cargo test --lib services::process::tests::a_dead_php_worker_is_healed_without_touching_the_rest -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn a_dead_php_worker_is_healed_without_touching_the_rest() {
        use crate::services::php;

        let version = php::active_id();
        assert!(!version.is_empty(), "needs at least one PHP installed");
        let base = php_pool::BASE_PORT + 80 * php_pool::PORT_BLOCK;
        let mut service = ProcessService::php_pinned(&version, base, no_op_sink());
        service.id = "php-worker-heal-test".to_string();

        let started = service.start().expect("php-cgi must start");
        assert_eq!(started.status, ServiceStatus::Running);
        assert_eq!(
            started.workers,
            Some(WorkerCount {
                running: php_pool::WORKERS_PER_VERSION,
                total: php_pool::WORKERS_PER_VERSION
            })
        );
        std::thread::sleep(Duration::from_millis(400));
        for port in php_pool::worker_ports(base) {
            assert!(
                std::net::TcpStream::connect(("127.0.0.1", port)).is_ok(),
                "no worker is listening on {port}"
            );
        }

        let pids = |service: &ProcessService| -> Vec<Option<u32>> {
            service
                .children
                .lock()
                .unwrap()
                .iter()
                .map(|slot| slot.as_ref().map(Child::id))
                .collect()
        };
        let before = pids(&service);
        let victim = before[1].unwrap();
        kill_process_tree(victim);
        std::thread::sleep(Duration::from_millis(400));

        assert!(
            service.crashed(),
            "a lost worker must mark the service crashed"
        );
        let degraded = service.info();
        assert_eq!(
            degraded.status,
            ServiceStatus::Running,
            "the rest still serve"
        );
        assert_eq!(
            degraded.workers.map(|w| w.running),
            Some(php_pool::WORKERS_PER_VERSION - 1)
        );

        service.start().expect("healing start must succeed");
        assert!(!service.crashed());
        let after = pids(&service);
        println!("before: {before:?}\nafter:  {after:?}");
        for (worker, (old, new)) in before.iter().zip(&after).enumerate() {
            if worker == 1 {
                assert_ne!(old, new, "the dead worker must have been replaced");
                assert!(new.is_some());
            } else {
                assert_eq!(old, new, "worker {worker} must not have been restarted");
            }
        }

        let stopped = service.stop().unwrap();
        assert_eq!(stopped.status, ServiceStatus::Stopped);
        let _ = fs::remove_dir_all(runtime_dir(&service.id).unwrap());
    }

    /// Path of whatever `php-cgi.exe` is running right now, straight from
    /// the OS — the point is to check the real process, not our own record
    /// of what we think we spawned.
    fn running_php_cgi_path() -> String {
        let output = Command::new("powershell")
            .args([
                "-NoProfile",
                "-Command",
                "(Get-Process -Name php-cgi -ErrorAction SilentlyContinue).Path",
            ])
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout).to_string()
    }

    /// The full pipeline for real: a project folder on disk -> vhost
    /// generated -> nginx + php-cgi both started through the actual
    /// `ProcessService`/`vhosts` code (not the manual shell script this was
    /// prototyped with) -> curl through nginx with a `Host` header and get
    /// back real PHP output. Requires nginx and php installed. Run with:
    /// `cargo test --lib services::process::tests::vhost_pipeline_serves_a_real_project -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn vhost_pipeline_serves_a_real_project() {
        use crate::services::projects::www_root;
        use crate::services::vhosts::sync_vhosts;

        let project_dir = www_root().unwrap().join("rezure-pipeline-test");
        let _ = fs::remove_dir_all(&project_dir);
        fs::create_dir_all(&project_dir).unwrap();
        fs::write(
            project_dir.join("index.php"),
            r#"<?php echo "pipeline ok: " . $_SERVER['REQUEST_URI'];"#,
        )
        .unwrap();

        sync_vhosts(&std::collections::HashMap::new(), |_wanted| {
            std::collections::BTreeMap::new()
        })
        .expect("project must be detected and its vhost written");

        let php = ProcessService::php(no_op_sink()).unwrap();
        let nginx = ProcessService::nginx(no_op_sink()).unwrap();

        let cleanup = || {
            let _ = nginx.stop();
            let _ = php.stop();
            let _ = fs::remove_dir_all(&project_dir);
        };

        php.start()
            .expect("php-cgi must be installed to run this test");
        if let Err(err) = nginx.start() {
            cleanup();
            panic!("nginx failed to start: {err}");
        }

        // Give nginx a moment to finish binding before the first request.
        std::thread::sleep(std::time::Duration::from_millis(500));

        let body = Command::new("curl")
            .args([
                "-s",
                "-H",
                "Host: rezure-pipeline-test.test",
                "http://127.0.0.1/foo?x=1",
            ])
            .output()
            .map(|out| String::from_utf8_lossy(&out.stdout).into_owned());

        cleanup();

        let body = body.expect("curl must be available to run this test");
        assert_eq!(body, "pipeline ok: /foo?x=1");
    }

    /// A project folder with a one-file Node server that listens on `PORT`,
    /// and an empty `node_modules` so it reads as installed.
    fn node_project(name: &str, server: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rezure-test-dev-server-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("node_modules")).unwrap();
        fs::write(
            dir.join("package.json"),
            r#"{ "name": "rezure-dev-test", "scripts": { "start": "node server.js" } }"#,
        )
        .unwrap();
        fs::write(dir.join("server.js"), server).unwrap();
        dir
    }

    fn free_port() -> u16 {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.local_addr().unwrap().port()
    }

    fn dev_spec(dir: &Path, port: u16, port_mode: PortMode) -> DevSpec {
        DevSpec {
            project_id: "rezure-dev-test".to_string(),
            name: "rezure-dev-test".to_string(),
            domain: "rezure-dev-test.test".to_string(),
            framework: "Node".to_string(),
            dir: dir.to_path_buf(),
            port,
            port_mode,
            port_mode_setting: None,
            default_port_mode: PortMode::Env,
            script: Some("start".to_string()),
            script_setting: None,
            scripts: vec!["start".to_string()],
            package_manager: dev_servers::PackageManager::Npm,
            node_pin: None,
            auto_start: true,
        }
    }

    /// The whole dev server path with a real `npm run start`: started, waited
    /// on until it answers, then stopped with nothing left holding the port.
    /// Needs Node.js (Rezure's or on `PATH`). Run with
    /// `cargo test --lib services::process::tests::a_dev_server_starts_answers_and_stops_cleanly -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn a_dev_server_starts_answers_and_stops_cleanly() {
        let dir = node_project(
            "lifecycle",
            "require('http').createServer((q, r) => r.end('dev ok')).listen(process.env.PORT, () => console.log('listening on ' + process.env.PORT));",
        );
        let port = free_port();
        let spec = dev_spec(&dir, port, PortMode::Env);
        let service =
            ProcessService::dev_server(&spec, Arc::new(|line| println!("  | {}", line.text)));

        let info = service.start().expect("the dev server must start");
        assert_eq!(info.status, ServiceStatus::Running);
        assert!(dev_server_answers(port));

        let info = service.stop().unwrap();
        assert_eq!(info.status, ServiceStatus::Stopped);
        std::thread::sleep(Duration::from_millis(500));
        assert!(
            !dev_server_answers(port),
            "stopping npm must take the node it started down with it"
        );
        assert!(ports::holder(port).is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    /// A stop pressed while a start is still waiting for the server to
    /// answer has to win: once both calls return, the service must not be
    /// running.
    ///
    /// `start_missing` keeps the process it just spawned in a local
    /// `spawned` list until the server answers, so a stop that reaches the
    /// service in that window finds `children` empty and kills nothing; the
    /// start then registers the process as running. TahapFND-01 proved it
    /// here: `stop returned Ok(Starting), start returned Ok(Running), final:
    /// Running`. The same window exists for the databases.
    ///
    /// Fixed in TahapFND-04 one level up, not inside `ProcessService`: both
    /// calls go through `services::lifecycle`, which holds the service's key
    /// in `ops_lock` for the whole start, so the stop waits for it and then
    /// stops. Still `#[ignore]` only because it needs Node, like the other
    /// dev server tests; the same race is covered without Node by
    /// `lifecycle::tests::a_stop_during_a_start_waits_for_it_then_stops`.
    /// Run with
    /// `cargo test --lib services::process::tests::a_stop_during_start_leaves_the_service_stopped -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn a_stop_during_start_leaves_the_service_stopped() {
        use crate::services::activity::Actor;
        use crate::services::ctx::Ctx;
        use crate::services::{lifecycle, ServiceManager};

        // Answers only after a few seconds, so the stop lands mid-start.
        let dir = node_project(
            "stop-during-start",
            "setTimeout(() => require('http').createServer((q, r) => r.end('late')).listen(process.env.PORT, () => console.log('listening')), 4000);",
        );
        let port = free_port();
        let spec = dev_spec(&dir, port, PortMode::Env);
        let service: ServiceHandle = Arc::new(ProcessService::dev_server(
            &spec,
            Arc::new(|line: &LogLine| println!("  | {}", line.text)),
        ));
        let id = service.id().to_string();
        let (ctx, _) = Ctx::for_test(ServiceManager::new(vec![Arc::clone(&service)]));

        let starter = {
            let ctx = ctx.clone();
            let id = id.clone();
            std::thread::spawn(move || lifecycle::start(&ctx, &id, Actor::Ui))
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        while service.info().status != ServiceStatus::Starting && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        let status_when_stopping = service.info().status;
        let stopped = lifecycle::stop(&ctx, &id, Actor::Ui).map(|info| info.status);
        let started = starter.join().unwrap().map(|info| info.status);
        let final_status = service.info().status;
        println!(
            "while stopping: {status_when_stopping:?}, stop returned {stopped:?}, start returned {started:?}, final: {final_status:?}"
        );

        // Cleaned up before asserting, so a failure leaves no node behind.
        let _ = service.force_stop();
        let _ = fs::remove_dir_all(&dir);

        assert_eq!(
            status_when_stopping,
            ServiceStatus::Starting,
            "the stop must land while the start is in progress"
        );
        assert_eq!(
            final_status,
            ServiceStatus::Stopped,
            "the stop pressed during the start was ignored: stop returned {stopped:?}, start returned {started:?}"
        );
        assert!(
            !dev_server_answers(port),
            "nothing may be left listening once the stop has returned"
        );
    }

    /// A `fixed` app that listens somewhere else is reported with the port
    /// it actually took, in seconds rather than after the full timeout.
    #[test]
    #[ignore]
    fn a_dev_server_on_the_wrong_port_says_which_one() {
        let actual = free_port();
        let dir = node_project(
            "wrong-port",
            &format!("require('http').createServer((q, r) => r.end('x')).listen({actual});"),
        );
        let expected = free_port();
        let spec = dev_spec(&dir, expected, PortMode::Fixed);
        let service = ProcessService::dev_server(&spec, no_op_sink());

        let started = Instant::now();
        let err = service.start().unwrap_err().to_string();
        println!("{err} (after {:?})", started.elapsed());
        assert!(err.contains(&format!(":{actual}")), "{err}");
        assert!(started.elapsed() < Duration::from_secs(30));
        assert_eq!(service.info().status, ServiceStatus::Stopped);
        let _ = fs::remove_dir_all(&dir);
    }

    /// A dev server that crashes on start reports what it said.
    #[test]
    #[ignore]
    fn a_dev_server_that_dies_reports_its_last_words() {
        let dir = node_project(
            "dies",
            "console.error('Cannot find module vite'); process.exit(1);",
        );
        let spec = dev_spec(&dir, free_port(), PortMode::Env);
        let service = ProcessService::dev_server(&spec, no_op_sink());

        let err = service.start().unwrap_err().to_string();
        println!("{err}");
        assert!(err.contains("Cannot find module vite"), "{err}");
        let _ = fs::remove_dir_all(&dir);
    }

    /// Each line a service writes is in the shared buffers, with its level,
    /// by the time the sink (in the app: the `service://log` event) hears of
    /// it — so a Logs page that loads the backlog and then listens can't
    /// miss a line between the two.
    #[test]
    fn output_is_kept_in_the_buffers_before_the_sink_hears_of_it() {
        let logs = Logs::new();
        let kept = logs.clone();
        let heard = Arc::new(Mutex::new(Vec::new()));
        let seen = heard.clone();
        let sink: LogSink = Arc::new(move |line: &LogLine| {
            let buffered = kept.backlog(Some("mariadb"), 10).contains(line);
            seen.lock().unwrap().push((line.clone(), buffered));
        });
        spawn_log_reader(
            logs.clone(),
            sink,
            OutputClock::default(),
            "mariadb".to_string(),
            LogStream::Stderr,
            std::io::Cursor::new(
                b"[Note] ready for connections
[ERROR] bind failed
"
                .to_vec(),
            ),
        );

        let deadline = Instant::now() + Duration::from_secs(5);
        while heard.lock().unwrap().len() < 2 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let heard = heard.lock().unwrap();
        assert!(heard.iter().all(|(_, buffered)| *buffered));
        let levels: Vec<Level> = heard.iter().map(|(line, _)| line.level).collect();
        assert_eq!(levels, [Level::Info, Level::Error]);
        assert_eq!(
            logs.backlog(Some("mariadb"), 10),
            heard
                .iter()
                .map(|(line, _)| line.clone())
                .collect::<Vec<_>>(),
        );
    }

    /// Why a dev server didn't come up is read from what it said since its
    /// latest spawn, not from an earlier run's output or another source's.
    #[test]
    fn a_dev_server_is_diagnosed_from_this_runs_output_only() {
        let logs = Logs::new();
        let dir = std::env::temp_dir().join("rezure-test-diagnose-missing");
        let spec = dev_spec(&dir, free_port(), PortMode::Env);
        let service = ProcessService::dev_server(&spec, no_op_sink()).with_logs(logs.clone());
        let id = service.id.clone();

        logs.push(&id, LogStream::Stderr, "Error: an earlier run's failure");
        service.spawn_seq.store(logs.last_seq(), Ordering::SeqCst);
        logs.push(
            "php",
            LogStream::Stderr,
            "PHP Fatal error: not the dev server",
        );
        logs.push(&id, LogStream::Stdout, "");
        logs.push(&id, LogStream::Stderr, "Error: Cannot find module 'vite'");

        let failure = service.diagnose("it exited (exit code: 1)".to_string(), &spec);
        let said = failure.output.join(
            "
",
        );
        assert!(said.contains("Cannot find module 'vite'"), "{said}");
        assert!(!said.contains("earlier run"), "{said}");
        assert!(!said.contains("not the dev server"), "{said}");
    }
}
