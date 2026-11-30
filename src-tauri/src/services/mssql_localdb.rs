//! SQL Server Express LocalDB as a Rezure service — a local SQL Server for
//! projects that use one, started and stopped like everything else on the
//! Services page.
//!
//! # Why this isn't a `ProcessService`
//!
//! Every other service is a process Rezure spawns, owns, and tracks by PID.
//! LocalDB is not: `SqlLocalDB.exe` asks Windows to start the instance's
//! `sqlservr.exe`, and that process belongs to LocalDB's own machinery,
//! not to whoever asked. It also listens on no TCP port at all — clients
//! reach it over a named pipe, addressed as `(localdb)\Rezure`. So the state
//! here is read back from `SqlLocalDB info` every time rather than kept, and
//! the card shows that address where other services show a port.
//!
//! LocalDB also starts *itself* when a client connects to a stopped
//! instance. That's why nothing here caches "stopped": a PHP request can
//! turn it on between two polls.
//!
//! # The instance
//!
//! One named instance, [`INSTANCE`], created on first use. LocalDB instances
//! belong to the Windows user that created them, and the PHP Rezure spawns
//! runs as that same user — which is what lets a project connect with
//! Windows Authentication and no password at all, the same "no credentials
//! for a throwaway local server" stance `services::database` takes for
//! MariaDB.
//!
//! # Reaching it over TCP
//!
//! Most SQL clients — TablePlus, DBeaver, HeidiSQL — only speak to SQL Server
//! over TCP, and so can't reach a named pipe at all. `services::localdb_bridge`
//! forwards a fixed local port to whatever pipe the instance has right now,
//! and `services::mssql::ensure_localdb_login` gives those clients a login
//! they can use without Windows Authentication.
//!
//! Installing LocalDB is `services::msi`'s job.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use super::activity::{Actor, Domain};
use super::ctx::Ctx;
use super::telemetry::Payload;
use super::{lifecycle, localdb_health, msi};
use super::{Service, ServiceInfo, ServiceStatus};
use crate::utils::command::HiddenWindow;
use crate::utils::error::AppError;
use crate::utils::paths;

/// The instance Rezure creates and manages.
pub const INSTANCE: &str = "Rezure";

/// What a client puts in its `Server=` / `DB_HOST` to reach [`INSTANCE`].
pub const SERVER_ADDRESS: &str = r"(localdb)\Rezure";

/// The service id. Not `mssql-localdb`: the frontend and stored logs key
/// off it, and "sqlserver" is what someone types when filtering the logs.
pub const SERVICE_ID: &str = "sqlserver";

pub const SERVICE_NAME: &str = "SQL Server LocalDB";

/// `SqlLocalDB.exe` of the newest LocalDB installed.
///
/// Found by its documented install location — `Microsoft SQL Server\<NNN>\
/// Tools\Binn` under Program Files, where `NNN` is the major version times
/// ten (`160` for 2022) — rather than through `PATH`: the installer adds
/// itself to the machine `PATH`, but a Rezure that was already running when
/// it did so still has the old one.
pub fn locate() -> Option<PathBuf> {
    let root = PathBuf::from(std::env::var_os("ProgramFiles")?).join("Microsoft SQL Server");
    newest_tool(&root)
}

fn newest_tool(root: &Path) -> Option<PathBuf> {
    std::fs::read_dir(root)
        .ok()?
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| {
            let version: u32 = entry.file_name().to_str()?.parse().ok()?;
            let exe = entry
                .path()
                .join("Tools")
                .join("Binn")
                .join("SqlLocalDB.exe");
            exe.is_file().then_some((version, exe))
        })
        .max_by_key(|(version, _)| *version)
        .map(|(_, exe)| exe)
}

pub fn is_installed() -> bool {
    locate().is_some()
}

/// `C:\Program Files\Microsoft SQL Server` — where every LocalDB release
/// installs, each in its own `<NNN>` folder.
fn sql_server_root() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("ProgramFiles")?).join("Microsoft SQL Server"))
}

/// The engine a LocalDB release installs: `<NNN>\LocalDB\Binn\sqlservr.exe`,
/// where `NNN` is the major version times ten (`150` for 2019). Releases
/// install side by side, each into its own folder.
fn engine_exe(root: &Path, folder: u32) -> PathBuf {
    root.join(folder.to_string())
        .join("LocalDB")
        .join("Binn")
        .join("sqlservr.exe")
}

/// Whether the LocalDB release in `folder` (`150` for 2019) is installed.
pub fn is_release_installed(folder: u32) -> bool {
    sql_server_root().is_some_and(|root| engine_exe(&root, folder).is_file())
}

/// The `SqlLocalDB create` version argument for a release folder —
/// `150` → `15.0`.
fn create_version_arg(folder: u32) -> String {
    format!("{}.0", folder / 10)
}

/// `15.0.2000.5` → `150`, the folder a release installs into.
fn folder_of_version(version: &str) -> Option<u32> {
    let major: u32 = version.split('.').next()?.trim().parse().ok()?;
    Some(major * 10)
}

/// The release folder of the engine [`INSTANCE`] was last seen on, `0`
/// before it has been read. Kept so [`release_label`] can report the release
/// actually in use without spawning `SqlLocalDB` itself.
static INSTANCE_FOLDER: AtomicU32 = AtomicU32::new(0);

/// The release folder [`INSTANCE`] was created on (`150` for 2019), or
/// `None` when it doesn't exist yet.
pub fn instance_folder() -> Option<u32> {
    let exe = locate()?;
    let info = instance_info(&exe);
    if !info.exists {
        return None;
    }
    folder_of_version(&info.version)
}

/// The marketing release for an internal major version (`16` → `2022`).
pub fn release_for_major(major: &str) -> Option<&'static str> {
    Some(match major {
        "17" => "2025",
        "16" => "2022",
        "15" => "2019",
        "14" => "2017",
        "13" => "2016",
        "12" => "2014",
        "11" => "2012",
        "10_50" => "2008 R2",
        "10" => "2008",
        _ => return None,
    })
}

/// `SQL Server 2022 LocalDB` for the LocalDB that's installed — what
/// `services::telemetry` reports as the SQL Server in use. `None` when LocalDB
/// isn't installed.
///
/// The release the instance was last seen on, when it has been read this
/// run; otherwise the folder the newest install went to. Either way it costs
/// no process spawn, on a path that runs for every service start.
pub fn release_label() -> Option<String> {
    let exe = locate()?;
    match INSTANCE_FOLDER.load(Ordering::Relaxed) {
        0 => release_label_of(&exe),
        folder => Some(release_label_for(folder)),
    }
}

/// `…\Microsoft SQL Server\160\Tools\Binn\SqlLocalDB.exe` → the `160`, which
/// is the major version times ten.
fn release_label_of(exe: &Path) -> Option<String> {
    let folder = exe.ancestors().nth(3)?.file_name()?.to_str()?;
    Some(release_label_for(folder.parse::<u32>().ok()?))
}

/// `SQL Server 2019 LocalDB` for the release folder `150`.
fn release_label_for(folder: u32) -> String {
    let major = (folder / 10).to_string();
    match release_for_major(&major) {
        Some(release) => format!("SQL Server {release} LocalDB"),
        // A release newer than this knows: still worth reporting, as a number.
        None => format!("SQL Server LocalDB {major}"),
    }
}

/// `C:\rezure\data\mssql` — where the databases Rezure creates or restores
/// keep their `.mdf`/`.ldf` files.
///
/// Spelled out on every `CREATE DATABASE` because LocalDB's own default is
/// the root of the user's profile folder (`C:\Users\<name>\blog.mdf`), which
/// is the last place anyone looks for a database and the first one a cleanup
/// tool sweeps.
pub fn data_dir() -> Result<PathBuf, AppError> {
    let dir = paths::data()?.join("mssql");
    std::fs::create_dir_all(&dir)
        .map_err(|e| AppError::Io(format!("could not create {}: {e}", dir.display())))?;
    Ok(dir)
}

/// What `SqlLocalDB info Rezure` reports.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct InstanceInfo {
    exists: bool,
    running: bool,
    version: String,
    /// `\\.\pipe\LOCALDB#2A8F1D3C\tsql\query` while running. A new name
    /// every time the instance starts, so it's never worth keeping.
    pipe: Option<String>,
}

/// Reads `SqlLocalDB info`'s `Key:   value` lines. An instance exists when
/// the record names it; a missing one prints a sentence instead.
fn parse_info(stdout: &str) -> InstanceInfo {
    let field = |key: &str| {
        stdout.lines().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            (name.trim() == key).then(|| value.trim().to_string())
        })
    };
    InstanceInfo {
        exists: field("Name").is_some_and(|name| !name.is_empty()),
        running: field("State").is_some_and(|state| state.eq_ignore_ascii_case("Running")),
        version: field("Version").unwrap_or_default(),
        pipe: field("Instance pipe name")
            .and_then(|pipe| pipe.strip_prefix("np:").map(str::to_string))
            .filter(|pipe| !pipe.is_empty()),
    }
}

/// The newest version `SqlLocalDB versions` lists — `Microsoft SQL Server
/// 2022 (16.0.1000.6)` → `16.0.1000.6` — for the card to show before the
/// instance exists to report its own.
fn parse_versions(stdout: &str) -> String {
    stdout
        .lines()
        .filter_map(|line| {
            let inner = line.trim().strip_suffix(')')?;
            Some(inner[inner.rfind('(')? + 1..].to_string())
        })
        .max_by(|a, b| super::binaries::compare_versions(a, b))
        .unwrap_or_default()
}

/// An instance of LocalDB that isn't Rezure's own — typically
/// `MSSQLLocalDB`, the one Visual Studio and most tutorials use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OtherInstance {
    pub name: String,
    pub running: bool,
}

/// The instance names `SqlLocalDB info` prints, one per line.
fn parse_instance_names(stdout: &str) -> Vec<String> {
    stdout
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect()
}

/// Every LocalDB instance except [`INSTANCE`], with whether it's running.
///
/// Read-only: nothing is created or started. `SqlLocalDB info` lists the
/// automatic `MSSQLLocalDB` even before anything has created it — LocalDB
/// makes it by itself on the first connection — and `info <name>` then says
/// it "is not created", which here reads as stopped rather than as missing:
/// it's still a perfectly good address to connect to.
pub fn other_instances() -> Vec<OtherInstance> {
    let Some(exe) = locate() else {
        return Vec::new();
    };
    let Ok(listing) = sqllocaldb(&exe, &["info"]) else {
        return Vec::new();
    };
    parse_instance_names(&listing)
        .into_iter()
        .filter(|name| !name.eq_ignore_ascii_case(INSTANCE))
        .map(|name| {
            let running = sqllocaldb(&exe, &["info", &name])
                .map(|stdout| parse_info(&stdout).running)
                .unwrap_or(false);
            OtherInstance { name, running }
        })
        .collect()
}

/// The sentence `SqlLocalDB.exe` opens every failure with.
const FAILURE_MARKER: &str = "failed because of the following error";

/// The reason in a failure message — the lines after "… failed because of
/// the following error:", which is the part worth showing.
fn failure_reason(output: &str) -> Option<String> {
    let at = output.find(FAILURE_MARKER)?;
    let reason = output[at + FAILURE_MARKER.len()..]
        .trim_start_matches(':')
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    Some(if reason.is_empty() {
        output.trim().to_string()
    } else {
        reason
    })
}

/// Runs `SqlLocalDB <args>`, returning stdout on success and the tool's own
/// reason on failure.
///
/// The exit code can't decide which: `SqlLocalDB.exe` exits 0 even when it
/// fails — a `start` of an instance that doesn't exist included — and says
/// so only in text, on stdout for `info` and on stderr for the rest.
fn sqllocaldb(exe: &Path, args: &[&str]) -> Result<String, String> {
    let output = Command::new(exe)
        .args(args)
        .hidden()
        .output()
        .map_err(|e| format!("could not run SqlLocalDB.exe: {e}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    if let Some(reason) = failure_reason(&format!("{stdout}\n{stderr}")) {
        return Err(reason);
    }
    if !output.status.success() {
        let message = [stderr.trim(), stdout.trim()]
            .into_iter()
            .find(|text| !text.is_empty())
            .unwrap_or("SqlLocalDB.exe failed")
            .to_string();
        return Err(message);
    }
    Ok(stdout)
}

/// Status reads are cached this long, so the Services page's poll and a
/// Databases page load landing together cost one `SqlLocalDB info`, not
/// several. Short enough that LocalDB starting itself on a client's connect
/// still shows up on the next poll.
const INFO_CACHE: Duration = Duration::from_millis(1500);

fn info_cache() -> &'static Mutex<Option<(Instant, InstanceInfo)>> {
    static CACHE: Mutex<Option<(Instant, InstanceInfo)>> = Mutex::new(None);
    &CACHE
}

fn forget_cached_info() {
    *info_cache().lock().unwrap_or_else(|e| e.into_inner()) = None;
}

fn instance_info(exe: &Path) -> InstanceInfo {
    let mut cache = info_cache().lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, info)) = cache.as_ref() {
        if at.elapsed() < INFO_CACHE {
            return info.clone();
        }
    }
    let mut info = match sqllocaldb(exe, &["info", INSTANCE]) {
        Ok(stdout) => parse_info(&stdout),
        Err(_) => InstanceInfo::default(),
    };
    if info.exists {
        if let Some(folder) = folder_of_version(&info.version) {
            INSTANCE_FOLDER.store(folder, Ordering::Relaxed);
        }
    }
    if info.version.is_empty() {
        info.version = sqllocaldb(exe, &["versions"])
            .map(|stdout| parse_versions(&stdout))
            .unwrap_or_default();
    }
    *cache = Some((Instant::now(), info.clone()));
    info
}

/// Makes sure [`INSTANCE`] exists, creating it — stopped — if it doesn't.
/// Returns whether it had to.
///
/// Run as soon as LocalDB is installed, and at startup, rather than left to
/// the first Start: once the instance exists, LocalDB starts it by itself
/// the moment a client connects, so a project pointed at `(localdb)\Rezure`
/// works whether or not anyone pressed Start. Before it exists, it fails.
///
/// `create` starts the instance once to build its system databases, so it
/// fails for the same reasons a start does — and is reported the same way,
/// through `localdb_health::start_failure`.
pub fn ensure_created() -> Result<bool, AppError> {
    let exe = locate().ok_or_else(|| AppError::BinaryNotInstalled(SERVICE_NAME.to_string()))?;
    if instance_info(&exe).exists {
        return Ok(false);
    }
    create_instance(&exe, None)?;
    Ok(true)
}

/// `SqlLocalDB create Rezure [15.0]` — on the release in `folder`, or the
/// newest one installed when that's `None`.
fn create_instance(exe: &Path, folder: Option<u32>) -> Result<(), AppError> {
    let version = folder.map(create_version_arg);
    let mut args = vec!["create", INSTANCE];
    if let Some(version) = version.as_deref() {
        args.push(version);
    }
    let since = SystemTime::now();
    sqllocaldb(exe, &args).map_err(|reason| localdb_health::start_failure(reason, since))?;
    forget_cached_info();
    log::info!(
        "created the LocalDB instance {INSTANCE} on {}",
        version.as_deref().unwrap_or("the newest installed release")
    );
    Ok(())
}

/// Makes sure [`INSTANCE`] exists and is running, creating it on first use.
///
/// Called by the service's Start, and by `services::mssql` before it
/// connects: unlike LocalDB's automatic `MSSQLLocalDB`, a *named* instance is
/// never created on demand, and a project pointed at `(localdb)\Rezure`
/// before anyone pressed Start would otherwise fail with "instance not
/// found".
///
/// Success is judged by reading the instance's state back afterwards, not
/// by what `SqlLocalDB start` printed: [`sqllocaldb`] recognises a failure by
/// its English wording, and on a Windows set to another language the tool's
/// messages — and so a failure — could read as success.
pub fn ensure_running() -> Result<(), AppError> {
    let exe = locate().ok_or_else(|| AppError::BinaryNotInstalled(SERVICE_NAME.to_string()))?;
    let info = instance_info(&exe);
    if info.running {
        return Ok(());
    }
    if !info.exists {
        ensure_created()?;
    }
    forget_cached_info();
    let since = SystemTime::now();
    sqllocaldb(&exe, &["start", INSTANCE])
        .map_err(|reason| localdb_health::start_failure(reason, since))?;
    forget_cached_info();
    if !instance_info(&exe).running {
        return Err(localdb_health::start_failure(
            "LocalDB reported the instance stopped right after starting it".to_string(),
            since,
        ));
    }
    Ok(())
}

/// Deletes [`INSTANCE`] and creates it afresh, then starts it — the way out
/// of an instance whose system databases were left broken, typically by a
/// `create` that failed half way, and how the instance moves to another
/// release: `folder` is the one to create it on (`150` for 2019). `None`
/// keeps the release it was on, or takes the newest installed when that
/// can't be read.
///
/// Databases attached to the old instance are detached by this; their
/// `.mdf`/`.ldf` files stay where they are, in [`data_dir`]. The UI says so
/// before offering it.
pub fn recreate(folder: Option<u32>) -> Result<(), AppError> {
    let exe = locate().ok_or_else(|| AppError::BinaryNotInstalled(SERVICE_NAME.to_string()))?;
    let folder = folder
        .or_else(|| {
            let info = instance_info(&exe);
            info.exists
                .then(|| folder_of_version(&info.version))
                .flatten()
        })
        .filter(|folder| is_release_installed(*folder));
    if instance_info(&exe).exists {
        // A stopped instance makes `stop` fail; that's fine, `delete` is
        // what matters.
        let _ = sqllocaldb(&exe, &["stop", INSTANCE, "-k"]);
        sqllocaldb(&exe, &["delete", INSTANCE]).map_err(|reason| AppError::LocalDbStartFailed {
            reason: format!("couldn't delete the old instance: {reason}"),
        })?;
        forget_cached_info();
        log::info!("deleted the LocalDB instance {INSTANCE} to recreate it");
    }
    // The new instance has none of the old one's logins.
    super::mssql::forget_localdb_login();
    INSTANCE_FOLDER.store(0, Ordering::Relaxed);
    create_instance(&exe, folder)?;
    ensure_running()
}

/// The pipe the running instance listens on, starting it first if need be —
/// what `services::localdb_bridge` connects each TCP client to.
pub fn pipe_path() -> Result<String, AppError> {
    ensure_running()?;
    let exe = locate().ok_or_else(|| AppError::BinaryNotInstalled(SERVICE_NAME.to_string()))?;
    instance_info(&exe)
        .pipe
        .ok_or_else(|| AppError::ProcessSpawnFailed {
            name: SERVICE_NAME.to_string(),
            reason: "LocalDB reported no pipe for the running instance".to_string(),
        })
}

/// The key that guards Rezure's LocalDB instance itself — recreating it,
/// moving it to another release — beside its `service:sqlserver` key.
pub const INSTANCE_KEY: &str = "localdb";

/// Deletes Rezure's LocalDB instance, creates it afresh and starts it — for
/// an instance left broken by an earlier failed start. Detaches whatever
/// databases the old one had; the UI says so before asking.
pub fn recreate_instance(ctx: &Ctx, actor: Actor) -> Result<ServiceInfo, AppError> {
    replace_instance(ctx, actor, "recreate", None)
}

/// Moves Rezure's LocalDB instance to the installed release `package` names
/// (its `services::msi` package id), by recreating it there. Like
/// [`recreate_instance`] this detaches the old instance's databases, and
/// ones from a newer release can't be attached to an older one.
pub fn switch_release(ctx: &Ctx, package: &str, actor: Actor) -> Result<ServiceInfo, AppError> {
    let folder = resolve_release(package)?;
    replace_instance(ctx, actor, "switch", Some(folder))
}

/// The LocalDB folder of the release `package` names, if it's one Rezure
/// offers and it's installed. An unknown one lists the releases there are.
fn resolve_release(package: &str) -> Result<u32, AppError> {
    let releases: Vec<&msi::MsiPackage> = msi::PACKAGES
        .iter()
        .filter(|pkg| pkg.localdb_folder().is_some())
        .collect();
    let Some(pkg) = releases.iter().find(|pkg| pkg.id == package) else {
        return Err(AppError::InvalidChoice {
            what: "LocalDB release".to_string(),
            value: package.to_string(),
            available: releases.iter().map(|pkg| pkg.id.to_string()).collect(),
        });
    };
    if !pkg.is_installed() {
        return Err(AppError::BinaryNotInstalled(pkg.name.to_string()));
    }
    pkg.localdb_folder()
        .ok_or_else(|| AppError::UnknownBinary(package.to_string()))
}

/// [`recreate`] (on `folder`'s release, or the current one), holding both
/// the instance's and the service's keys, then started — reported as a
/// start when the user asked, and recorded either way.
fn replace_instance(
    ctx: &Ctx,
    actor: Actor,
    operation: &str,
    folder: Option<u32>,
) -> Result<ServiceInfo, AppError> {
    let service = ctx.services.find(SERVICE_ID)?;
    let reported = actor == Actor::Ui;
    let result = lifecycle::with_keys(
        ctx,
        &service,
        &[INSTANCE_KEY],
        actor.clone(),
        operation,
        |s| {
            recreate(folder)?;
            Ok(s.info())
        },
    );
    if reported {
        match &result {
            Ok(info) => ctx.record_telemetry(
                "service.start",
                Some(&info.name),
                Payload::StackOf(info.clone()),
            ),
            Err(err) => ctx.record_error(err, &format!("localdb.{operation}"), SERVICE_ID),
        }
    }
    lifecycle::record(ctx, actor, Domain::LocalDb, operation, SERVICE_ID, &result);
    result
}

/// The LocalDB instance, on the Services page.
pub struct LocalDbService;

impl LocalDbService {
    fn stop_with(&self, kill: bool) -> Result<ServiceInfo, AppError> {
        let Some(exe) = locate() else {
            return Ok(self.info());
        };
        if instance_info(&exe).running {
            // Without `-k` this is a clean SHUTDOWN, which waits for open
            // transactions; `-k` kills the process, as Force stop promises.
            let mut args = vec!["stop", INSTANCE];
            if kill {
                args.push("-k");
            }
            let result = sqllocaldb(&exe, &args);
            forget_cached_info();
            result.map_err(|reason| AppError::ProcessSpawnFailed {
                name: SERVICE_NAME.to_string(),
                reason,
            })?;
        }
        Ok(self.info())
    }
}

impl Service for LocalDbService {
    fn id(&self) -> &str {
        SERVICE_ID
    }

    fn info(&self) -> ServiceInfo {
        let exe = locate();
        let instance = exe.as_deref().map(instance_info).unwrap_or_default();
        ServiceInfo {
            id: SERVICE_ID.to_string(),
            name: SERVICE_NAME.to_string(),
            category: "Database".to_string(),
            status: if instance.running {
                ServiceStatus::Running
            } else {
                ServiceStatus::Stopped
            },
            version: instance.version,
            // LocalDB's own listener is a named pipe — see the module docs.
            // The port is the bridge's, when it's listening.
            port: super::localdb_bridge::listening_port().unwrap_or(0),
            // The process is LocalDB's, not Rezure's, so there is no PID to
            // sample CPU from.
            cpu_percent: None,
            cpu_history: Vec::new(),
            workers: None,
            ports: super::localdb_bridge::listening_port()
                .into_iter()
                .collect(),
            installed: exe.is_some(),
            install_id: Some("sqllocaldb".to_string()),
            web_url: None,
            endpoint: Some(SERVER_ADDRESS.to_string()),
        }
    }

    fn start(&self) -> Result<ServiceInfo, AppError> {
        ensure_running()?;
        Ok(self.info())
    }

    fn stop(&self) -> Result<ServiceInfo, AppError> {
        self.stop_with(false)
    }

    fn force_stop(&self) -> Result<ServiceInfo, AppError> {
        self.stop_with(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unknown_release_lists_the_ones_rezure_offers() {
        let err = resolve_release("sqllocaldb-1999").unwrap_err();
        match err {
            AppError::InvalidChoice {
                what, available, ..
            } => {
                assert_eq!(what, "LocalDB release");
                assert!(!available.is_empty());
                assert!(available
                    .iter()
                    .all(|id| msi::find(id).and_then(|pkg| pkg.localdb_folder()).is_some()));
            }
            other => panic!("expected InvalidChoice, got {other:?}"),
        }
    }

    const RUNNING: &str = "Name:               Rezure\r\n\
        Version:            16.0.1000.6\r\n\
        Shared name:\r\n\
        Owner:              DESKTOP-1\\dev\r\n\
        Auto-create:        No\r\n\
        State:              Running\r\n\
        Last start time:    03/10/2026 18:40:12\r\n\
        Instance pipe name: np:\\\\.\\pipe\\LOCALDB#2A8F1D3C\\tsql\\query\r\n";

    /// Exactly what `SqlLocalDB info Rezure` prints, with exit code 0, for
    /// an instance nobody created yet.
    const MISSING: &str = "Printing of LocalDB instance \"Rezure\" information failed because \
        of the following error:\r\n\r\nLocalDB instance \"Rezure\" doesn't exist! \r\n";

    #[test]
    fn the_release_is_read_from_the_install_folder() {
        let label = |version: &str| {
            release_label_of(Path::new(&format!(
                r"C:\Program Files\Microsoft SQL Server\{version}\Tools\Binn\SqlLocalDB.exe"
            )))
        };
        assert_eq!(label("160").as_deref(), Some("SQL Server 2022 LocalDB"));
        assert_eq!(label("150").as_deref(), Some("SQL Server 2019 LocalDB"));
        // Not a release this knows yet: reported as its number, not dropped.
        assert_eq!(label("990").as_deref(), Some("SQL Server LocalDB 99"));
        // Not a version folder at all.
        assert_eq!(label("Shared"), None);
    }

    /// `SqlLocalDB info` with no name: one instance per line, including the
    /// automatic one before anything has created it.
    #[test]
    fn a_release_folder_maps_to_its_create_argument_and_back() {
        assert_eq!(create_version_arg(150), "15.0");
        assert_eq!(folder_of_version("15.0.2000.5"), Some(150));
        assert_eq!(folder_of_version("16.0.1000.6"), Some(160));
        assert_eq!(folder_of_version(""), None);
        assert_eq!(release_label_for(150), "SQL Server 2019 LocalDB");
        assert_eq!(release_label_for(990), "SQL Server LocalDB 99");
    }

    #[test]
    fn the_instance_listing_is_one_name_per_line() {
        assert_eq!(
            parse_instance_names("MSSQLLocalDB\r\nRezure\r\n\r\n"),
            vec!["MSSQLLocalDB", "Rezure"]
        );
        assert!(parse_instance_names("").is_empty());
    }

    /// Exactly what `SqlLocalDB info MSSQLLocalDB` prints on a machine where
    /// nothing has connected to it yet: not a record, and not a failure.
    #[test]
    fn an_automatic_instance_nobody_has_created_reads_as_stopped() {
        let info = parse_info("The automatic instance \"MSSQLLocalDB\" is not created.\r\n");
        assert!(!info.exists);
        assert!(!info.running);
    }

    #[test]
    fn a_running_instance_is_read_from_its_info_record() {
        let info = parse_info(RUNNING);
        assert!(info.exists);
        assert!(info.running);
        assert_eq!(info.version, "16.0.1000.6");
        assert_eq!(
            info.pipe.as_deref(),
            Some(r"\\.\pipe\LOCALDB#2A8F1D3C\tsql\query")
        );
    }

    #[test]
    fn a_stopped_instance_exists_but_is_not_running() {
        let info = parse_info(&RUNNING.replace("Running", "Stopped"));
        assert!(info.exists);
        assert!(!info.running);
    }

    /// The tool reports a missing instance in a sentence, not a record —
    /// that's the signal to create it, not an error to show.
    #[test]
    fn a_missing_instance_reads_as_not_existing() {
        let info = parse_info(MISSING);
        assert!(!info.exists);
        assert!(!info.running);
    }

    /// `SqlLocalDB.exe` exits 0 when it fails, so the failure has to be
    /// read from what it says — this is what let a `start` of an instance
    /// that was never created pass as a success.
    #[test]
    fn a_failure_is_recognised_by_its_wording_and_reduced_to_the_reason() {
        assert_eq!(
            failure_reason(
                "Start of LocalDB instance \"Rezure\" failed because of the following error:\r\n\
                 The specified LocalDB instance does not exist.\r\n"
            )
            .as_deref(),
            Some("The specified LocalDB instance does not exist.")
        );
        assert!(failure_reason(MISSING).is_some());
        assert!(failure_reason("LocalDB instance \"Rezure\" started.\r\n").is_none());
    }

    #[test]
    fn the_newest_installed_version_is_read_from_the_versions_list() {
        let listed = "Microsoft SQL Server 2019 (15.0.4153.1)\r\n\
                      Microsoft SQL Server 2022 (16.0.1000.6)\r\n";
        assert_eq!(parse_versions(listed), "16.0.1000.6");
        assert_eq!(parse_versions(""), "");
    }

    #[test]
    fn the_newest_installed_major_version_is_chosen() {
        let root = std::env::temp_dir().join(format!("rezure-test-localdb-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for version in ["150", "160", "Shared"] {
            let binn = root.join(version).join("Tools").join("Binn");
            std::fs::create_dir_all(&binn).unwrap();
            std::fs::write(binn.join("SqlLocalDB.exe"), b"").unwrap();
        }
        // A newer folder without the tool in it doesn't count.
        std::fs::create_dir_all(root.join("170")).unwrap();

        let found = newest_tool(&root).unwrap();
        assert!(found.starts_with(root.join("160")), "{}", found.display());
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Reads the real LocalDB on this machine, if there is one. Run with:
    /// `cargo test --lib services::mssql_localdb::tests::print_real_instance -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn print_real_instance() {
        println!("SqlLocalDB.exe: {:?}", locate());
        println!("{:?}", LocalDbService.info());
    }
}
