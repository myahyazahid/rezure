//! The live profile state behind the database switcher: which datadir the
//! one running server is pointed at, and whether a given switch is safe.
//!
//! Mirrors `services::php`'s shape — a process-wide `OnceLock<Mutex<_>>`
//! rather than state threaded through the `Service` trait — because
//! `ProcessService` has to resolve the datadir, port and binary at *spawn*
//! time for a switch to take effect, exactly the way it re-resolves PHP's
//! `php-cgi.exe`. Unlike PHP's, this state is persisted (`config::profiles`)
//! on every mutation.
//!
//! Everything that could destroy data lives here: [`check_can_switch_to`] is
//! the single gate a switch passes through, and it refuses far more often
//! than it allows.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};

use serde::Serialize;

use super::activity::{Actor, Change, Domain};
use super::binaries::{self, InstalledRuntime};
use super::ctx::Ctx;
use super::db_engine::{self, Engine, SERVER_EXE};
use super::{lifecycle, ops_lock, resolve, ServiceHandle, ServiceStatus};
use crate::config::profiles::{self, NewProfile, Profile, ProfileSource, ProfileStore};
use crate::utils::command::HiddenWindow;
use crate::utils::error::AppError;
use crate::utils::paths;

/// Where Rezure's own datadir lives — the seed profile points here, and it
/// stays the fallback a failed switch rolls back to.
///
/// Matches `services::process::runtime_dir("mariadb")/data`, the path the
/// bundled MariaDB has always used, so an install that predates profiles
/// keeps its existing databases instead of silently starting empty.
pub fn rezure_datadir() -> Result<PathBuf, AppError> {
    Ok(paths::data()?.join("mariadb").join("data"))
}

fn store_cell() -> &'static Mutex<ProfileStore> {
    static STORE: OnceLock<Mutex<ProfileStore>> = OnceLock::new();
    STORE.get_or_init(|| {
        let mut store = profiles::load();

        // Seeded lazily rather than at startup so the very first read is
        // always against a store that has somewhere to run, however the
        // file on disk got there.
        let version = binaries::find("mariadb")
            .map(|pkg| pkg.version.to_string())
            .unwrap_or_default();
        let mut changed = false;
        if let Ok(datadir) = rezure_datadir() {
            changed =
                profiles::ensure_default(&mut store, &datadir, Engine::MariaDb, version, 3306);
        }
        changed |= heal_missing_defaults_file(&mut store);

        if changed {
            if let Err(err) = profiles::save(&store) {
                log::warn!("could not persist the seeded profile store: {err}");
            }
        }
        Mutex::new(store)
    })
}

fn store() -> MutexGuard<'static, ProfileStore> {
    crate::utils::sync::lock(store_cell())
}

/// Fills in `defaults_file` for adopted profiles saved before Rezure knew
/// to record it.
///
/// Those profiles start their server with no `--defaults-file` and fail on
/// the privilege tables — a real failure that shipped, so healing them is
/// worth more than asking the user to delete and re-add. The `my.ini` sits
/// next to the binary already recorded, which is exactly where the tool
/// that owns it keeps one.
fn heal_missing_defaults_file(store: &mut ProfileStore) -> bool {
    let mut changed = false;

    for profile in &mut store.profiles {
        if profile.defaults_file.is_some() {
            continue;
        }
        let Some(binary_dir) = &profile.binary_dir else {
            continue;
        };

        // Both layouts the two tools actually use: XAMPP keeps `my.ini`
        // beside the binaries in `mysql\bin`, Laragon one level up in the
        // server folder that contains `bin`.
        let dir = Path::new(binary_dir);
        let found = [Some(dir.to_path_buf()), dir.parent().map(Path::to_path_buf)]
            .into_iter()
            .flatten()
            .flat_map(|base| [base.join("my.ini"), base.join("my.cnf")])
            .find(|candidate| candidate.is_file());

        if let Some(ini) = found {
            log::info!(
                "profile \"{}\" had no config recorded; adopting {}",
                profile.name,
                ini.display()
            );
            profile.defaults_file = Some(ini.display().to_string());
            changed = true;
        }
    }
    changed
}

/// Persists the store while it's still locked, so what's on disk can't
/// disagree with what's in memory.
fn persist(store: &ProfileStore) {
    if let Err(err) = profiles::save(store) {
        log::warn!("could not persist database profiles: {err}");
    }
}

/// The profile the server runs against right now.
pub fn active() -> Option<Profile> {
    store().active().cloned()
}

/// The profile `query` names: its id, or its name ignoring case. For input
/// that didn't come from the profile list — see `services::resolve`.
pub fn resolve(query: &str) -> Result<Profile, AppError> {
    resolve_among(query, &store().profiles)
}

fn resolve_among(query: &str, profiles: &[Profile]) -> Result<Profile, AppError> {
    let choices = profiles
        .iter()
        .map(|p| resolve::Choice::new(p.id.clone(), p.name.clone(), p.clone()))
        .collect();
    resolve::by_name("database profile", query, choices, |id, available| {
        AppError::ProfileNotFound { id, available }
    })
}

pub fn list() -> Vec<ProfileStatus> {
    let store = store();
    let active_id = store.active_profile_id.clone();
    store
        .profiles
        .iter()
        .map(|profile| ProfileStatus {
            active: Some(&profile.id) == active_id.as_ref(),
            // Resolved per row so the switcher can grey out (and explain)
            // a profile whose binary isn't installed, instead of only
            // finding out when the switch fails.
            binary_available: resolve_server_exe(profile).is_ok(),
            profile: profile.clone(),
        })
        .collect()
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileStatus {
    #[serde(flatten)]
    pub profile: Profile,
    pub active: bool,
    /// Whether a compatible engine binary is installed for this profile.
    pub binary_available: bool,
}

/// How a profile's declared version lines up with an installed binary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compatibility {
    /// Same `major.minor`; only the patch differs, if anything. Safe.
    Compatible,
    /// Same major, different minor (8.0 vs 8.4, MariaDB 10.4 vs 10.11).
    /// Starting anyway performs a **one-way** in-place upgrade, so this is
    /// refused rather than "logged and proceeded".
    NeedsUpgrade,
    /// Different major. Never openable.
    Incompatible,
}

/// Splits a version into `(major, minor)`, ignoring the patch.
fn major_minor(version: &str) -> Option<(u64, u64)> {
    let mut parts = version
        .split(['.', '-'])
        .filter_map(|p| p.parse::<u64>().ok());
    Some((parts.next()?, parts.next().unwrap_or(0)))
}

/// Compares a datadir's version against a candidate binary's.
///
/// Deliberately stricter than the original spec, which called "same major,
/// different minor" generally safe. That's true for a *patch* bump
/// (8.0.30 → 8.0.36) and it's what the spec's example actually shows — but
/// a minor bump like MySQL 8.0 → 8.4 or MariaDB 10.4 → 10.11 rewrites the
/// datadir on first start and cannot be undone. Since the whole premise
/// here is opening data another tool owns, an irreversible rewrite is not
/// something to do on a "log a note".
pub fn compatibility(datadir_version: &str, binary_version: &str) -> Compatibility {
    match (major_minor(datadir_version), major_minor(binary_version)) {
        (Some((dm, dn)), Some((bm, bn))) => {
            if dm != bm {
                Compatibility::Incompatible
            } else if dn != bn {
                Compatibility::NeedsUpgrade
            } else {
                Compatibility::Compatible
            }
        }
        // An unknown version can't be reasoned about; the caller treats
        // this as "ask the user", never as "go ahead".
        _ => Compatibility::Incompatible,
    }
}

/// Every installed binary for an engine, newest first.
pub fn installed_binaries(engine: Engine) -> Vec<InstalledRuntime> {
    binaries::discover(engine.family(), SERVER_EXE)
}

/// Picks the binary a profile should run on: the newest whose
/// `major.minor` matches the datadir's.
///
/// A profile with no recorded version falls back to the newest installed
/// build of its engine — the honest choice when there's nothing to match
/// against, and the reason the add-profile flow tries hard to detect one.
///
/// So does a profile whose datadir is still empty: the version match exists
/// to protect data a server already wrote, and there is none yet. Without
/// this, the seeded "Rezure" profile — stamped with the manifest's MariaDB
/// version (11.2.2), a branch the catalog doesn't offer — could never start
/// on a fresh machine, whatever version the user installed. The version it
/// actually got bootstrapped with is then recorded by [`record_version`].
pub fn resolve_server_exe(profile: &Profile) -> Result<PathBuf, AppError> {
    // A profile that names its own build wins outright — that's the whole
    // point of adopting one, and silently falling back to a different
    // version would start the wrong binary against real data.
    if let Some(dir) = &profile.binary_dir {
        return server_exe_in(Path::new(dir)).ok_or_else(|| AppError::EngineBinaryMissing {
            engine: profile.engine.label().to_string(),
            version: format!("{} (at {dir})", profile.version),
        });
    }

    let installed = installed_binaries(profile.engine);
    if installed.is_empty() {
        return Err(AppError::EngineBinaryMissing {
            engine: profile.engine.label().to_string(),
            version: if profile.version.is_empty() {
                "any version".to_string()
            } else {
                profile.version.clone()
            },
        });
    }

    if profile.version.is_empty() || db_engine::needs_bootstrap(Path::new(&profile.datadir_path)) {
        return Ok(installed[0].exe.clone());
    }

    installed
        .iter()
        .find(|runtime| {
            compatibility(&profile.version, &runtime.version) == Compatibility::Compatible
        })
        .map(|runtime| runtime.exe.clone())
        .ok_or_else(|| AppError::EngineBinaryMissing {
            engine: profile.engine.label().to_string(),
            version: profile.version.clone(),
        })
}

/// Records the version of the binary at `exe` as profile `id`'s, after that
/// binary bootstrapped the profile's datadir. From then on
/// [`resolve_server_exe`] matches against what the data really is, not the
/// version the profile was seeded with. A no-op when the binary isn't one
/// Rezure can name a version for, or the version is already right.
pub fn record_version(id: &str, exe: &Path) {
    let mut store = store();
    let Some(profile) = store.profiles.iter_mut().find(|p| p.id == id) else {
        return;
    };
    let Some(version) = installed_binaries(profile.engine)
        .into_iter()
        .find(|runtime| runtime.exe == exe)
        .map(|runtime| runtime.version)
    else {
        return;
    };
    if profile.version == version {
        return;
    }
    log::info!(
        "profile \"{}\" was bootstrapped by {} {version}; recording that over {:?}",
        profile.name,
        profile.engine.label(),
        profile.version
    );
    profile.version = version;
    persist(&store);
}

/// `mysqld.exe` inside `dir`, or inside its `bin` — the two shapes a
/// server folder comes in, matching what [`detect`] reports.
fn server_exe_in(dir: &Path) -> Option<PathBuf> {
    [dir.join(SERVER_EXE), dir.join("bin").join(SERVER_EXE)]
        .into_iter()
        .find(|candidate| candidate.is_file())
}

/// Asks a server binary which engine and version it really is.
///
/// `mysqld --version` prints e.g. `mysqld  Ver 10.4.32-MariaDB for Win64`
/// or `mysqld  Ver 8.4.3 for Win64`. Trusting the folder name instead is
/// how a profile ends up pointed at a build that can't open its datadir.
fn identify_server(exe: &Path) -> Option<(Engine, String)> {
    let output = std::process::Command::new(exe)
        .arg("--version")
        .hidden()
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout).to_string();

    let engine = if text.to_lowercase().contains("mariadb") {
        Engine::MariaDb
    } else {
        Engine::MySql
    };
    let version = binaries::version_from_folder_name(text.split("Ver ").nth(1)?)?;
    Some((engine, version))
}

/// Whether a live server process already owns this datadir.
///
/// Starting a second server against a datadir another one has open is the
/// single action that reliably corrupts InnoDB, so this is the check the
/// whole feature's safety rests on.
///
/// # Why the running processes, and not the pid file
///
/// A server writes a `<hostname>.pid` into its datadir and removes it on a
/// clean stop, which makes it a tempting thing to read. It isn't reliable:
/// on this machine Laragon's datadir held a `.pid` naming process 24496
/// while nothing of the sort was running, and — worse for us — a datadir
/// whose owner was force-killed keeps a pid file that outlives it. Trusting
/// it fails in *both* directions: refusing a switch that's perfectly safe,
/// and allowing one that isn't when a live server's pid file is missing or
/// out of date.
///
/// So the authority is the process table: every live `mysqld`/`mariadbd` is
/// asked what `--datadir` it was started with, and the answer is compared as
/// a path. That's the same fact the pid file was only ever an approximation
/// of, read from the thing that actually knows it.
fn datadir_holder(data_dir: &Path) -> Option<u32> {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

    let mut sys = System::new();
    sys.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always),
    );

    let target = data_dir.display().to_string();

    for (pid, process) in sys.processes() {
        let name = process.name().to_string_lossy().to_lowercase();
        if !name.contains("mysqld") && !name.contains("mariadbd") {
            continue;
        }

        let holds_it = process.cmd().iter().any(|arg| {
            arg.to_string_lossy()
                .strip_prefix("--datadir=")
                .is_some_and(|dir| profiles::same_path(dir, &target))
        });
        if holds_it {
            return Some(pid.as_u32());
        }
    }
    None
}

/// The single gate every switch passes through.
///
/// Ordered cheapest-and-most-fatal first: a datadir written by the other
/// engine is unopenable no matter what else is true, so it's checked before
/// anything that touches the filesystem or process table.
pub fn check_can_switch_to(profile: &Profile) -> Result<(), AppError> {
    let data_dir = Path::new(&profile.datadir_path);

    // A datadir Rezure is about to create is exempt — there's nothing to
    // read an engine off, and bootstrap will write it correctly.
    if !db_engine::needs_bootstrap(data_dir) {
        if let Some(found) = Engine::detect_from_datadir(data_dir) {
            if found != profile.engine {
                return Err(AppError::EngineMismatch {
                    found: found.label().to_string(),
                    expected: profile.engine.label().to_string(),
                });
            }
        }
    }

    resolve_server_exe(profile)?;

    // Last, because it's the only check that has to walk the process table.
    if let Some(pid) = datadir_holder(data_dir) {
        log::warn!(
            "{} is held by a live server process (pid {pid})",
            profile.datadir_path
        );
        return Err(AppError::DatadirInUse {
            name: match profile.source {
                ProfileSource::Laragon => "Laragon".to_string(),
                ProfileSource::Xampp => "XAMPP".to_string(),
                _ => "Another".to_string(),
            },
        });
    }

    Ok(())
}

/// Points the switcher at `id` after [`check_can_switch_to`] has passed,
/// and saves that. Only the store: stopping and starting the server around
/// it, and rolling back when the new datadir won't start, is [`switch`]'s.
pub fn set_active(id: &str) -> Result<Profile, AppError> {
    let mut store = store();
    let profile = store.find(id)?.clone();

    store.active_profile_id = Some(profile.id.clone());
    if let Some(entry) = store.profiles.iter_mut().find(|p| p.id == profile.id) {
        entry.last_used_at = Some(profiles::now_secs());
    }
    persist(&store);

    Ok(profile)
}

/// What the add-profile flow supplies. `engine` is a *suggestion* — the
/// datadir's own markers win where they exist.
pub struct AddProfile {
    pub name: String,
    pub datadir_path: String,
    pub engine: Option<Engine>,
    pub version: String,
    pub port: u16,
    pub source: ProfileSource,
    pub binary_dir: Option<String>,
    pub defaults_file: Option<String>,
}

/// Registers an existing datadir as a profile. Reads the engine off the
/// folder rather than trusting the caller — see [`Engine::detect_from_datadir`].
pub fn add(request: AddProfile) -> Result<Profile, AppError> {
    let AddProfile {
        name,
        datadir_path,
        engine,
        version,
        port,
        source,
        binary_dir,
        defaults_file,
    } = request;
    let data_dir = Path::new(&datadir_path);
    let detected = Engine::detect_from_datadir(data_dir);

    // What the folder says wins over what the form said: a user who picks
    // "MySQL" for a MariaDB datadir would otherwise have saved a profile
    // that corrupts on first start.
    let engine = match (detected, engine) {
        (Some(found), _) => found,
        (None, Some(chosen)) => chosen,
        (None, None) => {
            return Err(AppError::NotADatadir {
                path: datadir_path,
                engine: "MySQL or MariaDB".to_string(),
            })
        }
    };

    // A named build is checked against the datadir it's being paired with
    // *before* the profile is saved, so a mismatch surfaces here rather
    // than as a failed switch — or worse, a successful one onto the wrong
    // engine. The binary's own `--version` is the authority, not the path.
    let version = match &binary_dir {
        Some(dir) => {
            let exe = server_exe_in(Path::new(dir)).ok_or_else(|| AppError::NotADatadir {
                path: dir.clone(),
                engine: format!("a folder holding {SERVER_EXE}"),
            })?;
            let (binary_engine, binary_version) =
                identify_server(&exe).ok_or_else(|| AppError::NotADatadir {
                    path: dir.clone(),
                    engine: "a working database server".to_string(),
                })?;

            if binary_engine != engine {
                return Err(AppError::EngineMismatch {
                    found: engine.label().to_string(),
                    expected: binary_engine.label().to_string(),
                });
            }
            // Trust the binary over whatever version the form carried.
            binary_version
        }
        None => version,
    };

    let mut store = store();
    let profile = profiles::add(
        &mut store,
        NewProfile {
            name,
            datadir_path,
            engine,
            version,
            port,
            source,
            binary_dir,
            defaults_file,
        },
    )?;
    persist(&store);
    Ok(profile)
}

pub fn remove(id: &str) -> Result<(), AppError> {
    let mut store = store();
    profiles::remove(&mut store, id)?;
    persist(&store);
    Ok(())
}

/// A datadir found on the machine that isn't a profile yet.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectedDatadir {
    pub name: String,
    pub datadir_path: String,
    pub engine: Engine,
    pub version: String,
    pub source: ProfileSource,
    /// The engine binary that came with it, if one was found next to the
    /// config. Offered as a one-click "use this build" in the add flow,
    /// since a datadir is useless without a binary of its own major.minor.
    pub binary_dir: Option<String>,
    /// The `my.ini` that build launches with — carried through to the
    /// profile because the datadir depends on it, not merely prefers it.
    pub defaults_file: Option<String>,
}

/// Scans for other tools' MySQL/MariaDB data.
///
/// Read-only and never registers anything by itself — the caller shows what
/// was found and the user decides. Anything already registered as a profile
/// is filtered out so a second scan doesn't re-offer it.
pub fn detect() -> Vec<DetectedDatadir> {
    let store = store();
    let mut found = detect_laragon();
    found.extend(detect_xampp());
    found.retain(|candidate| {
        store
            .datadir_taken_by(&candidate.datadir_path, None)
            .is_none()
    });
    found
}

/// Laragon keeps one folder per installed server under `bin\mysql`, each
/// with its own `my.ini` naming the datadir it uses — which is *not*
/// derivable from the folder name (`mysql-8.4.3-winx64` uses
/// `data\mysql-8.4`), so the ini is read rather than guessed.
fn detect_laragon() -> Vec<DetectedDatadir> {
    let bin_root = Path::new(r"C:\laragon\bin\mysql");
    let Ok(entries) = std::fs::read_dir(bin_root) else {
        return Vec::new();
    };

    let mut found = Vec::new();
    for entry in entries.filter_map(Result::ok) {
        let server_dir = entry.path();
        let Some(folder) = server_dir.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let ini = server_dir.join("my.ini");
        let Some(data_dir) = read_ini_datadir(&ini) else {
            continue;
        };
        let data_path = PathBuf::from(&data_dir);
        let Some(engine) = Engine::detect_from_datadir(&data_path) else {
            // No readable datadir behind this server — nothing to adopt.
            continue;
        };

        found.push(DetectedDatadir {
            name: format!("Laragon {}", version_from(folder)),
            datadir_path: data_path.display().to_string(),
            engine,
            version: version_from(folder),
            source: ProfileSource::Laragon,
            binary_dir: dir_with_server(&server_dir),
            defaults_file: Some(ini.display().to_string()),
        });
    }
    found
}

/// XAMPP has a single fixed layout, so the datadir is known and only the
/// version has to be asked for — from the binary itself, since nothing in
/// the path carries it.
fn detect_xampp() -> Vec<DetectedDatadir> {
    let data_path = PathBuf::from(r"C:\xampp\mysql\data");
    let Some(engine) = Engine::detect_from_datadir(&data_path) else {
        return Vec::new();
    };
    let bin_dir = PathBuf::from(r"C:\xampp\mysql\bin");

    vec![DetectedDatadir {
        name: "XAMPP".to_string(),
        datadir_path: data_path.display().to_string(),
        engine,
        version: server_version(&bin_dir.join(SERVER_EXE)).unwrap_or_default(),
        source: ProfileSource::Xampp,
        binary_dir: dir_with_server(bin_dir.parent().unwrap_or(&bin_dir)),
        defaults_file: Some(bin_dir.join("my.ini"))
            .filter(|ini| ini.is_file())
            .map(|ini| ini.display().to_string()),
    }]
}

/// Pulls `datadir=...` out of a `my.ini`, tolerating the quoting and
/// slash direction these files vary in.
fn read_ini_datadir(ini: &Path) -> Option<String> {
    ini_datadir(&std::fs::read_to_string(ini).ok()?)
}

/// The first `1.2`/`1.2.3`-shaped token in a folder name, reusing the same
/// parser the PHP switcher uses so `mysql-8.4.3-winx64` reads as `8.4.3`.
fn version_from(folder: &str) -> String {
    binaries::version_from_folder_name(folder).unwrap_or_default()
}

/// The folder holding `mysqld.exe` — either this one or its `bin`.
fn dir_with_server(dir: &Path) -> Option<String> {
    for candidate in [dir.to_path_buf(), dir.join("bin")] {
        if candidate.join(SERVER_EXE).is_file() {
            return Some(candidate.display().to_string());
        }
    }
    None
}

/// Asks a server binary its own version, for datadirs whose path carries
/// none. Output looks like `mysqld  Ver 10.4.32-MariaDB for Win64`.
fn server_version(exe: &Path) -> Option<String> {
    let output = std::process::Command::new(exe)
        .arg("--version")
        .hidden()
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let after_ver = text.split("Ver ").nth(1)?;
    let token = after_ver.split_whitespace().next()?;
    binaries::version_from_folder_name(token)
}

// ------------------------------------------------------- inspecting a folder

/// What [`inspect_dir`] read from a MySQL/MariaDB install folder.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DbDirInspection {
    /// The folder, as it was given.
    pub folder: String,
    /// The config the server launches with: `my.ini` or `my.cnf` in the
    /// folder or its `bin`. `None` when there's neither.
    pub config_file: Option<String>,
    /// `datadir=` from that config, made absolute against the folder when
    /// it's written relative (as MySQL resolves it against its basedir).
    pub datadir: Option<String>,
    pub datadir_exists: bool,
    /// The engine that wrote the datadir, from its own files — see
    /// `Engine::detect_from_datadir`. `None` for an empty or unrecognised
    /// one.
    pub datadir_engine: Option<Engine>,
    /// `port=` from the server's section of that config.
    pub port: Option<u16>,
    /// The folder holding the server binary, when there is one.
    pub binary_dir: Option<String>,
    /// The binary's version: from its version resource, read without
    /// running it, or else from the folder's name.
    pub binary_version: Option<String>,
    /// Which engine the binary is: MariaDB when the folder says so or it
    /// ships `mariadbd.exe`, MySQL otherwise.
    pub binary_engine: Option<Engine>,
    /// What's worth knowing before adding it as a profile, in words.
    pub warnings: Vec<String>,
}

/// Reads what matters about the MySQL/MariaDB install in `folder` (Laragon's
/// `D:\laragon\bin\mysql\mysql-8.0.30`, say) — for datadirs outside the
/// standard places [`detect`] looks.
///
/// Reads only `my.ini`/`my.cnf` (in `folder` or its `bin`), and of those
/// only `datadir=` and `port=`; learns the server's version from its
/// executable's version resource, **never by running it** — the folder may
/// have been named by an AI app over MCP; and checks whether the datadir
/// exists and which engine wrote it. Writes nothing. `folder` must be an
/// existing folder.
pub fn inspect_dir(folder: &str) -> Result<DbDirInspection, AppError> {
    let dir = Path::new(folder.trim());
    if !dir.is_absolute() || !dir.is_dir() {
        return Err(AppError::NotAFolder {
            path: folder.to_string(),
            expected: "give the full path of a MySQL or MariaDB install folder".to_string(),
        });
    }
    let mut warnings = Vec::new();

    let config = ["my.ini", "my.cnf"]
        .into_iter()
        .flat_map(|name| [dir.join(name), dir.join("bin").join(name)])
        .find(|candidate| candidate.is_file());
    let content = config
        .as_ref()
        .and_then(|path| std::fs::read_to_string(path).ok());
    match (&config, &content) {
        (None, _) => warnings.push(format!(
            "no my.ini or my.cnf in {} or its bin folder - the server would start on its built-in defaults",
            dir.display()
        )),
        (Some(path), None) => warnings.push(format!("{} couldn't be read", path.display())),
        _ => {}
    }

    let datadir = content.as_deref().and_then(ini_datadir).map(|value| {
        let path = PathBuf::from(&value);
        if path.is_absolute() {
            path
        } else {
            dir.join(path)
        }
    });
    if let (Some(path), None) = (&config, &datadir) {
        if content.is_some() {
            warnings.push(format!("{} has no datadir= line", path.display()));
        }
    }
    let datadir_exists = datadir.as_ref().is_some_and(|path| path.is_dir());
    let datadir_engine = datadir
        .as_deref()
        .filter(|_| datadir_exists)
        .and_then(Engine::detect_from_datadir);
    if let Some(path) = &datadir {
        if !datadir_exists {
            warnings.push(format!("the datadir {} doesn't exist", path.display()));
        }
    }

    let exe = server_exe_in(dir);
    let binary_dir = exe
        .as_ref()
        .and_then(|exe| exe.parent())
        .map(|parent| parent.display().to_string());
    let folder_name = dir.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let binary_version = exe
        .as_deref()
        .and_then(crate::utils::file_version::read)
        .or_else(|| binaries::version_from_folder_name(folder_name));
    let binary_engine = exe.as_ref().map(|exe| {
        let ships_mariadbd = exe.with_file_name("mariadbd.exe").is_file();
        if ships_mariadbd || folder_name.to_lowercase().contains("mariadb") {
            Engine::MariaDb
        } else {
            Engine::MySql
        }
    });
    if exe.is_none() {
        warnings.push(format!(
            "no {SERVER_EXE} in {} or its bin folder - adding a profile needs an installed server of the datadir's version",
            dir.display()
        ));
    }
    if let (Some(data), Some(binary)) = (datadir_engine, binary_engine) {
        if data != binary {
            warnings.push(format!(
                "the datadir was written by {} but this folder's server is {} - they can't open each other's data",
                data.label(),
                binary.label()
            ));
        }
    }

    Ok(DbDirInspection {
        folder: dir.display().to_string(),
        config_file: config.map(|path| path.display().to_string()),
        datadir: datadir.map(|path| path.display().to_string()),
        datadir_exists,
        datadir_engine,
        port: content.as_deref().and_then(ini_port),
        binary_dir,
        binary_version,
        binary_engine,
        warnings,
    })
}

/// `datadir=` out of a `my.ini`'s text, tolerating the quoting and slash
/// direction these files vary in.
fn ini_datadir(content: &str) -> Option<String> {
    for line in content.lines() {
        let line = line.trim();
        if line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        let Some(rest) = line.strip_prefix("datadir") else {
            continue;
        };
        let value = rest
            .trim_start()
            .strip_prefix('=')?
            .trim()
            .trim_matches('"');
        if !value.is_empty() {
            return Some(value.replace('/', "\\"));
        }
    }
    None
}

/// `port=` out of a `my.ini`'s text: the server's own (`[mysqld]`,
/// `[mariadb]`, `[server]` and their variants) over a client section's,
/// which names where clients connect, not where the server listens.
fn ini_port(content: &str) -> Option<u16> {
    let mut section = String::new();
    let mut any = None;
    for line in content.lines() {
        let line = line.trim();
        if line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = name.trim().to_lowercase();
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim() != "port" {
            continue;
        }
        let Ok(port) = value.trim().trim_matches('"').parse::<u16>() else {
            continue;
        };
        let server_section =
            section.starts_with("mysqld") || section.starts_with("mariadb") || section == "server";
        if server_section {
            return Some(port);
        }
        any.get_or_insert(port);
    }
    any
}

// ------------------------------------------------------------------ actions

/// The key for which profile the database server runs on, and the profile
/// list itself.
pub const PROFILE_KEY: &str = "db_profile";

/// The database service's id in `ServiceManager` — see
/// `ProcessService::mariadb`. Still `mariadb` for continuity even though
/// the profile behind it may be MySQL.
pub const DB_SERVICE: &str = "mariadb";

/// What a switch did, beyond changing which profile is active.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SwitchResult {
    pub profiles: Vec<ProfileStatus>,
    /// True when the server is up and serving the new profile.
    pub running: bool,
    /// Set when the profile switched but the server wouldn't start on it.
    ///
    /// Only reachable when nothing was running beforehand: if a server that
    /// *was* running fails to come back, the whole switch is rolled back and
    /// this returns an error instead.
    pub start_error: Option<String>,
}

/// The parts of a switch that read or write the saved profiles and the
/// Databases page's target. Behind a trait so the switch's sequence can be
/// tested without the real `profiles.json`, `connections.json` or datadirs.
pub trait ProfileSystem {
    /// The profile `query` names — see [`resolve`].
    fn resolve(&self, query: &str) -> Result<Profile, AppError>;
    /// Whether `target` can be switched to — see [`check_can_switch_to`].
    fn check(&self, target: &Profile) -> Result<(), AppError>;
    /// The active profile.
    fn active(&self) -> Option<Profile>;
    /// Makes `id` the active profile, and saves that.
    fn set_active(&self, id: &str) -> Result<(), AppError>;
    /// Points the Databases page back at the local server.
    fn use_local_server(&self);
    /// Every profile, for the result.
    fn list(&self) -> Vec<ProfileStatus>;
}

/// The real [`ProfileSystem`]: the saved profile store and connections.
pub struct SavedProfiles;

impl ProfileSystem for SavedProfiles {
    fn resolve(&self, query: &str) -> Result<Profile, AppError> {
        resolve(query)
    }
    fn check(&self, target: &Profile) -> Result<(), AppError> {
        check_can_switch_to(target)
    }
    fn active(&self) -> Option<Profile> {
        active()
    }
    fn set_active(&self, id: &str) -> Result<(), AppError> {
        set_active(id).map(|_| ())
    }
    fn use_local_server(&self) {
        super::connections::clear_active();
    }
    fn list(&self) -> Vec<ProfileStatus> {
        list()
    }
}

/// Points the one database server at the datadir of the profile `query`
/// names.
///
/// The sequence, and why it's in this order:
///
/// 1. **Gate first.** [`check_can_switch_to`] refuses a datadir written by
///    the other engine, one with no compatible binary installed, or one
///    another application still has open — *before* anything is stopped,
///    so a refused switch costs the user nothing.
/// 2. **Local again.** Picking a datadir is the user saying they want to
///    look at local data; a remote connection left selected would list
///    another server's schemas under a switcher that claims this profile.
/// 3. **Stop cleanly.** `ProcessService::stop` asks the server to shut down
///    and only force-kills if it won't.
/// 4. **Point and start.** The datadir, port and binary are re-resolved from
///    the now-active profile at spawn time. The server is started even if it
///    was stopped beforehand: picking a profile is the user saying they want
///    to use that database.
/// 5. **Roll back on failure.** If the new profile won't start *and there
///    was a working server before*, the previous profile is made active
///    again and restarted, so a failed switch leaves a database rather than
///    none ([`AppError::SwitchRolledBack`]). When nothing was running there
///    is nothing to restore: the chosen profile stays selected and the start
///    failure is reported in the result.
///
/// Holds `db_profile`, the server's key and `config:connections` for the
/// whole of it. The stop and starts are recorded as the server's; the
/// switch itself under `DbProfiles`. Blocks for as long as a clean shutdown
/// takes.
pub fn switch(ctx: &Ctx, query: &str, actor: Actor) -> Result<SwitchResult, AppError> {
    switch_on(ctx, &SavedProfiles, query, actor)
}

fn switch_on(
    ctx: &Ctx,
    system: &dyn ProfileSystem,
    query: &str,
    actor: Actor,
) -> Result<SwitchResult, AppError> {
    let target = system.resolve(query)?;
    let service = ctx.services.find(DB_SERVICE)?;
    let _held = ctx.ops.acquire(
        &[
            PROFILE_KEY.to_string(),
            ops_lock::service_key(DB_SERVICE),
            super::connections::CONNECTIONS_KEY.to_string(),
        ],
        actor.clone(),
        "switch",
        lifecycle::mode_for(&actor),
    )?;

    let result = switch_locked(ctx, system, &target, &service, &actor);

    let change = Change::new(actor, Domain::DbProfiles, "switch", &target.id);
    ctx.record_activity(match &result {
        Ok(SwitchResult {
            start_error: Some(err),
            ..
        }) => change.detail(format!("{} - not started: {err}", target.name)),
        Ok(_) => change.detail(target.name.clone()),
        Err(err) => change.failed(err.to_string()),
    });
    result
}

/// [`switch`]'s steps, with its keys held.
fn switch_locked(
    ctx: &Ctx,
    system: &dyn ProfileSystem,
    target: &Profile,
    service: &ServiceHandle,
    actor: &Actor,
) -> Result<SwitchResult, AppError> {
    system.check(target)?;
    system.use_local_server();

    let previous = system.active();
    let was_running = service.info().status == ServiceStatus::Running;
    if was_running {
        let stopped = service.stop();
        lifecycle::record(
            ctx,
            actor.clone(),
            Domain::Services,
            "stop",
            DB_SERVICE,
            &stopped,
        );
        stopped?;
    }

    system.set_active(&target.id)?;

    let started = service.start();
    lifecycle::record(
        ctx,
        actor.clone(),
        Domain::Services,
        "start",
        DB_SERVICE,
        &started,
    );
    let start_err = match started {
        Ok(_) => {
            return Ok(SwitchResult {
                profiles: system.list(),
                running: true,
                start_error: None,
            })
        }
        Err(err) => err,
    };

    // Nothing was running, so there is no working database to restore — and
    // the profile the user picked is still the one they want.
    if !was_running {
        return Ok(SwitchResult {
            profiles: system.list(),
            running: false,
            start_error: Some(start_err.to_string()),
        });
    }

    // There was a working database a moment ago. Put it back.
    let restored = previous.as_ref().map(|profile| profile.name.clone());
    if let Some(previous) = &previous {
        if let Err(err) = system.set_active(&previous.id) {
            log::error!("rollback couldn't reselect the previous profile: {err}");
        }
        let restarted = service.start();
        lifecycle::record(
            ctx,
            actor.clone(),
            Domain::Services,
            "start",
            DB_SERVICE,
            &restarted,
        );
        if let Err(err) = restarted {
            log::error!("rollback failed to restart the previous profile: {err}");
        }
    }
    Err(AppError::SwitchRolledBack {
        restored: restored.unwrap_or_else(|| "the previous profile".to_string()),
        reason: start_err.to_string(),
    })
}

/// Saves a new profile — the datadir's engine and a named build are checked
/// first, see [`add`] — and returns every profile.
pub fn add_profile(
    ctx: &Ctx,
    request: AddProfile,
    actor: Actor,
) -> Result<Vec<ProfileStatus>, AppError> {
    let name = request.name.clone();
    let held = ctx.ops.acquire(
        &[PROFILE_KEY],
        actor.clone(),
        "add",
        lifecycle::mode_for(&actor),
    )?;
    let result = add(request);
    drop(held);
    lifecycle::record(ctx, actor, Domain::DbProfiles, "add", &name, &result);
    result?;
    Ok(list())
}

/// What a caller that mustn't name a build supplies to add a profile (an
/// AI app over MCP): everything [`AddProfile`] takes but where the server
/// binary and its `my.ini` come from.
pub struct AddDatadir {
    pub name: String,
    pub datadir_path: String,
    /// A suggestion, as in [`AddProfile`].
    pub engine: Option<Engine>,
    pub version: String,
    pub port: u16,
}

/// [`add_profile`] for a datadir alone. Its build (and the `my.ini` it
/// launches with) only ever comes from [`detect`] — a Laragon or XAMPP
/// folder Rezure found itself in its usual place, matched by datadir —
/// never from a path the caller sent, since switching to the profile runs
/// that binary. A datadir found nowhere becomes a custom profile without a
/// build of its own (TahapMCP-13 in `docs/v3/rezure-app-v3.9-phases-tasks.md`).
pub fn add_datadir_profile(
    ctx: &Ctx,
    request: AddDatadir,
    actor: Actor,
) -> Result<Vec<ProfileStatus>, AppError> {
    add_profile(ctx, with_found_build(request, detect()), actor)
}

/// The [`AddProfile`] for `request`: with the source, build and `my.ini` of
/// the datadir in `found` it names (however its path is spelled), or as a
/// custom profile without a build when it names none.
fn with_found_build(request: AddDatadir, found: Vec<DetectedDatadir>) -> AddProfile {
    let AddDatadir {
        name,
        datadir_path,
        engine,
        version,
        port,
    } = request;
    let detected = found
        .into_iter()
        .find(|candidate| profiles::same_path(&candidate.datadir_path, &datadir_path));
    let (source, binary_dir, defaults_file) = match detected {
        Some(found) => (found.source, found.binary_dir, found.defaults_file),
        None => (ProfileSource::Custom, None, None),
    };
    AddProfile {
        name,
        datadir_path,
        engine,
        version,
        port,
        source,
        binary_dir,
        defaults_file,
    }
}

/// Forgets the profile `query` names (its datadir is left alone) and
/// returns every profile left.
pub fn remove_profile(
    ctx: &Ctx,
    query: &str,
    actor: Actor,
) -> Result<Vec<ProfileStatus>, AppError> {
    let profile = resolve(query)?;
    let held = ctx.ops.acquire(
        &[PROFILE_KEY],
        actor.clone(),
        "remove",
        lifecycle::mode_for(&actor),
    )?;
    let result = remove(&profile.id);
    drop(held);
    lifecycle::record(
        ctx,
        actor,
        Domain::DbProfiles,
        "remove",
        &profile.id,
        &result,
    );
    result?;
    Ok(list())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn datadir_request(path: &str) -> AddDatadir {
        AddDatadir {
            name: "Laragon MySQL".to_string(),
            datadir_path: path.to_string(),
            engine: None,
            version: "8.0".to_string(),
            port: 3307,
        }
    }

    fn found_in_laragon() -> DetectedDatadir {
        DetectedDatadir {
            name: "mysql-8.0".to_string(),
            datadir_path: r"C:\laragon\data\mysql-8".to_string(),
            engine: Engine::MySql,
            version: "8.0.30".to_string(),
            source: ProfileSource::Laragon,
            binary_dir: Some(r"C:\laragon\bin\mysql\mysql-8.0.30-winx64".to_string()),
            defaults_file: Some(r"C:\laragon\bin\mysql\mysql-8.0.30-winx64\my.ini".to_string()),
        }
    }

    /// A datadir Rezure found itself brings its build, however the caller
    /// spelled the path.
    #[test]
    fn a_detected_datadir_brings_its_own_build() {
        let request = with_found_build(
            datadir_request("c:/Laragon/data/mysql-8/"),
            vec![found_in_laragon()],
        );
        assert_eq!(request.source, ProfileSource::Laragon);
        assert_eq!(
            request.binary_dir.as_deref(),
            Some(r"C:\laragon\bin\mysql\mysql-8.0.30-winx64")
        );
        assert!(request.defaults_file.is_some());
        assert_eq!(request.datadir_path, "c:/Laragon/data/mysql-8/");
        assert_eq!(request.port, 3307);
    }

    /// Anything else gets no build: there is no field to send one in, and a
    /// near miss (`mysql-8.4`, another drive) isn't a match.
    #[test]
    fn any_other_datadir_is_custom_without_a_build() {
        for path in [r"C:\laragon\data\mysql-8.4", r"D:\laragon\data\mysql-8"] {
            let request = with_found_build(datadir_request(path), vec![found_in_laragon()]);
            assert_eq!(request.source, ProfileSource::Custom, "{path}");
            assert!(request.binary_dir.is_none(), "{path}");
            assert!(request.defaults_file.is_none(), "{path}");
        }
    }

    fn profile(id: &str, name: &str) -> Profile {
        Profile {
            id: id.to_string(),
            name: name.to_string(),
            datadir_path: format!(r"C:\data\{id}"),
            engine: Engine::MariaDb,
            version: "11.8.2".to_string(),
            port: 3306,
            source: ProfileSource::Rezure,
            binary_dir: None,
            defaults_file: None,
            is_default: false,
            last_used_at: None,
        }
    }

    #[test]
    fn a_profile_resolves_by_id_or_name_and_lists_them_otherwise() {
        let profiles = [
            profile("p-1", "Rezure"),
            profile("p-2", "Laragon"),
            profile("p-3", "laragon"),
        ];

        assert_eq!(resolve_among("p-1", &profiles).unwrap().id, "p-1");
        assert_eq!(resolve_among("rezure", &profiles).unwrap().id, "p-1");

        let err = resolve_among("xampp", &profiles).unwrap_err();
        assert_eq!(
            err.to_string(),
            "database profile not found: xampp - choose one of: Rezure (p-1), Laragon (p-2), laragon (p-3)"
        );
        assert!(matches!(
            resolve_among("LARAGON", &profiles),
            Err(AppError::Ambiguous { .. })
        ));
    }

    #[test]
    fn a_patch_bump_is_safe_but_a_minor_bump_is_not() {
        // The spec's own example: same major.minor, newer patch.
        assert_eq!(compatibility("8.0.30", "8.0.36"), Compatibility::Compatible);
        // MySQL 8.0 -> 8.4 rewrites the datadir one-way, despite both being "8".
        assert_eq!(
            compatibility("8.0.30", "8.4.3"),
            Compatibility::NeedsUpgrade
        );
        // MariaDB's equivalent.
        assert_eq!(
            compatibility("10.4.32", "10.11.6"),
            Compatibility::NeedsUpgrade
        );
    }

    #[test]
    fn a_different_major_is_never_openable() {
        // Laragon ships both of these; picking the wrong one must not start.
        assert_eq!(compatibility("8.4.3", "9.6.0"), Compatibility::Incompatible);
        assert_eq!(
            compatibility("10.4.32", "11.2.2"),
            Compatibility::Incompatible
        );
    }

    /// An unreadable version must never fall through to "compatible" — the
    /// failure mode there is starting the wrong binary against real data.
    #[test]
    fn an_unparseable_version_is_treated_as_incompatible() {
        assert_eq!(compatibility("", "8.4.3"), Compatibility::Incompatible);
        assert_eq!(
            compatibility("unknown", "8.4.3"),
            Compatibility::Incompatible
        );
    }

    #[test]
    fn a_bare_major_minor_matches_a_full_patch_version() {
        assert_eq!(compatibility("8.4", "8.4.3"), Compatibility::Compatible);
    }

    #[test]
    fn a_profile_whose_engine_has_no_binaries_reports_which_is_missing() {
        let profile = Profile {
            id: "test".to_string(),
            name: "Nothing installed".to_string(),
            datadir_path: r"C:\nowhere".to_string(),
            // Nothing discovers a "mysql" family install unless the user
            // added one, which is exactly the state this asserts on.
            engine: Engine::MySql,
            version: "8.4.3".to_string(),
            port: 3306,
            source: ProfileSource::Laragon,
            binary_dir: None,
            defaults_file: None,
            is_default: false,
            last_used_at: None,
        };

        if installed_binaries(Engine::MySql).is_empty() {
            let err = resolve_server_exe(&profile).unwrap_err();
            assert!(
                matches!(err, AppError::EngineBinaryMissing { ref engine, .. } if engine == "MySQL"),
                "got: {err}"
            );
        }
    }

    /// The fresh-machine regression: the seeded profile says 11.2.2, the
    /// catalog has no 11.2, so whatever got installed must still be picked
    /// while the datadir is empty — and only then.
    #[test]
    fn an_empty_datadir_takes_any_installed_version_but_real_data_does_not() {
        let Ok(root) = binaries::user_bin_root() else {
            return;
        };
        let folder = root.join("mariadb").join("9.9.4");
        let bin = folder.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let fake = bin.join(SERVER_EXE);
        std::fs::write(&fake, b"not a real binary").unwrap();

        let datadir = std::env::temp_dir().join(format!("rezure-datadir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&datadir);
        let mut profile = Profile {
            id: "test".to_string(),
            name: "Rezure".to_string(),
            datadir_path: datadir.display().to_string(),
            engine: Engine::MariaDb,
            version: "11.2.2".to_string(),
            port: 3306,
            source: ProfileSource::Rezure,
            binary_dir: None,
            defaults_file: None,
            is_default: true,
            last_used_at: None,
        };

        let fresh = resolve_server_exe(&profile);

        // Data written by 11.2 must not be opened by 9.9.
        std::fs::create_dir_all(&datadir).unwrap();
        std::fs::write(datadir.join("ibdata1"), b"x").unwrap();
        profile.version = "11.2.2".to_string();
        let with_data = resolve_server_exe(&profile);

        let _ = std::fs::remove_dir_all(&folder);
        let _ = std::fs::remove_dir_all(&datadir);

        assert!(fresh.is_ok(), "an empty datadir must start: {fresh:?}");
        assert!(
            with_data.map_or(true, |exe| exe != fake),
            "real 11.2 data must never be handed a 9.9 binary"
        );
    }

    /// Refusing to open a MariaDB datadir with MySQL (or vice versa) is the
    /// single most important thing this module does.
    #[test]
    fn a_datadir_written_by_the_other_engine_is_refused() {
        let dir =
            std::env::temp_dir().join(format!("rezure-test-switchgate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // A MariaDB datadir...
        std::fs::write(dir.join("aria_log_control"), b"").unwrap();

        // ...claimed by a profile that says MySQL.
        let profile = Profile {
            id: "test".to_string(),
            name: "Mislabelled".to_string(),
            datadir_path: dir.display().to_string(),
            engine: Engine::MySql,
            version: "8.4.3".to_string(),
            port: 3306,
            source: ProfileSource::Custom,
            binary_dir: None,
            defaults_file: None,
            is_default: false,
            last_used_at: None,
        };

        let err = check_can_switch_to(&profile).unwrap_err();
        let _ = std::fs::remove_dir_all(&dir);

        assert!(
            matches!(err, AppError::EngineMismatch { .. }),
            "the engine mismatch must be caught before anything else, got: {err}"
        );
    }

    /// The whole adoption path against this machine's real Laragon install:
    /// detect it, register it as a profile, ask whether it could be switched
    /// to, then remove it again.
    ///
    /// Deliberately makes no claim about *which* answer the gate gives — that
    /// depends on whether Laragon's own server happens to be running right
    /// now. What it asserts is that the answer is a reasoned one: either the
    /// switch is allowed, or it's refused for a stated, recoverable reason,
    /// never an unexplained failure. Run with:
    /// `cargo test --lib services::db_profiles::tests::adopt_a_real_install -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn adopt_a_real_install() {
        let Some(found) = detect().into_iter().next() else {
            println!("nothing detected on this machine - nothing to adopt");
            return;
        };
        println!(
            "adopting {} ({} {}) at {}",
            found.name,
            found.engine.label(),
            found.version,
            found.datadir_path
        );

        let profile = add(AddProfile {
            name: found.name.clone(),
            datadir_path: found.datadir_path.clone(),
            engine: Some(found.engine),
            version: found.version.clone(),
            port: 3306,
            source: found.source,
            binary_dir: found.binary_dir.clone(),
            defaults_file: found.defaults_file.clone(),
        })
        .expect("adopting a detected datadir must succeed");

        // The binary has to resolve, or the profile is unusable on sight.
        let exe = resolve_server_exe(&profile);
        println!("resolved binary: {exe:?}");
        assert!(
            exe.is_ok(),
            "an adopted profile must resolve the build it was registered with"
        );

        match check_can_switch_to(&profile) {
            Ok(()) => println!("switch would be ALLOWED"),
            Err(err) => {
                println!("switch would be REFUSED: {err}");
                // Whatever the reason, it has to be one of the ones the UI
                // knows how to explain — not a bare io error.
                assert!(
                    matches!(
                        err,
                        AppError::DatadirInUse { .. }
                            | AppError::EngineMismatch { .. }
                            | AppError::EngineBinaryMissing { .. }
                    ),
                    "a refusal must be a stated reason, got: {err}"
                );
            }
        }

        remove(&profile.id).expect("cleanup");
        assert!(
            store().find(&profile.id).is_err(),
            "the test profile must not be left behind"
        );
    }

    /// Proves the in-use check reads the process table rather than the pid
    /// file, against whatever server is running right now.
    ///
    /// The case that motivated it: this machine had a `.pid` in Laragon's
    /// datadir naming a long-dead process, while a *different* live server
    /// held a different datadir. A pid-file check got both answers wrong.
    /// Run with:
    /// `cargo test --lib services::db_profiles::tests::in_use_follows_the_running_process -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn in_use_follows_the_running_process() {
        use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

        let mut sys = System::new();
        sys.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always),
        );

        let mut checked = 0;
        for (pid, process) in sys.processes() {
            let name = process.name().to_string_lossy().to_lowercase();
            if !name.contains("mysqld") && !name.contains("mariadbd") {
                continue;
            }
            let Some(dir) = process.cmd().iter().find_map(|arg| {
                arg.to_string_lossy()
                    .strip_prefix("--datadir=")
                    .map(str::to_string)
            }) else {
                continue;
            };

            println!("live server {pid} holds {dir}");
            assert_eq!(
                datadir_holder(Path::new(&dir)),
                Some(pid.as_u32()),
                "a datadir held by a running server must read as in use"
            );
            checked += 1;
        }

        if checked == 0 {
            println!("no database server running - nothing to check");
            return;
        }

        // And a folder nobody has open must not read as in use, or every
        // switch would be blocked forever.
        assert_eq!(
            datadir_holder(Path::new(r"C:\definitely\not\a\datadir")),
            None
        );
    }

    /// Reports what the real machine would allow. Run with:
    /// `cargo test --lib services::db_profiles::tests::print_real_state -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn print_real_state() {
        for engine in [Engine::MySql, Engine::MariaDb] {
            let found = installed_binaries(engine);
            println!(
                "{}: {} installed {:?}",
                engine.label(),
                found.len(),
                found.iter().map(|r| &r.version).collect::<Vec<_>>()
            );
        }
        for status in list() {
            println!(
                "profile {:12} {:8} {:10} active={:5} binary={:5} {}",
                status.profile.name,
                status.profile.engine.label(),
                status.profile.version,
                status.active,
                status.binary_available,
                status.profile.datadir_path,
            );
        }
        for found in detect() {
            println!(
                "detected {:16} {:8} {:10} {} (binaries: {:?})",
                found.name,
                found.engine.label(),
                found.version,
                found.datadir_path,
                found.binary_dir,
            );
            // What `add` would actually record — the binary's own answer,
            // which has to agree with the datadir it's being paired with.
            if let Some(dir) = &found.binary_dir {
                let identified =
                    server_exe_in(Path::new(dir)).and_then(|exe| identify_server(&exe));
                println!("   binary identifies itself as {identified:?}");
                if let Some((engine, _)) = identified {
                    assert_eq!(
                        engine, found.engine,
                        "the binary's engine must match the datadir's"
                    );
                }
            }
        }
    }

    // -------------------------------------------------------------- switch

    mod switching {
        use std::collections::HashSet;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, Mutex};

        use super::super::*;
        use super::profile;
        use crate::services::activity::Outcome;
        use crate::services::{Service, ServiceInfo, ServiceManager};
        use crate::utils::sync::lock;

        type Log = Arc<Mutex<Vec<String>>>;

        /// Saved profiles in memory: which is active is shared with the
        /// fake server, which can't start on a profile marked broken.
        struct FakeProfiles {
            profiles: Vec<Profile>,
            active: Arc<Mutex<Option<String>>>,
            refuse: bool,
            log: Log,
        }

        impl ProfileSystem for FakeProfiles {
            fn resolve(&self, query: &str) -> Result<Profile, AppError> {
                resolve_among(query, &self.profiles)
            }
            fn check(&self, target: &Profile) -> Result<(), AppError> {
                if self.refuse {
                    return Err(AppError::EngineMismatch {
                        found: "MySQL".to_string(),
                        expected: format!("MariaDB for {}", target.name),
                    });
                }
                Ok(())
            }
            fn active(&self) -> Option<Profile> {
                let id = lock(&self.active).clone()?;
                self.profiles.iter().find(|p| p.id == id).cloned()
            }
            fn set_active(&self, id: &str) -> Result<(), AppError> {
                lock(&self.log).push(format!("select:{id}"));
                *lock(&self.active) = Some(id.to_string());
                Ok(())
            }
            fn use_local_server(&self) {
                lock(&self.log).push("use_local".to_string());
            }
            fn list(&self) -> Vec<ProfileStatus> {
                Vec::new()
            }
        }

        struct FakeServer {
            running: AtomicBool,
            active: Arc<Mutex<Option<String>>>,
            broken: HashSet<String>,
            log: Log,
        }

        impl Service for FakeServer {
            fn id(&self) -> &str {
                DB_SERVICE
            }
            fn info(&self) -> ServiceInfo {
                ServiceInfo {
                    id: DB_SERVICE.to_string(),
                    name: "MariaDB".to_string(),
                    category: "Database".to_string(),
                    status: if self.running.load(Ordering::SeqCst) {
                        ServiceStatus::Running
                    } else {
                        ServiceStatus::Stopped
                    },
                    version: String::new(),
                    port: 3306,
                    cpu_percent: None,
                    cpu_history: Vec::new(),
                    workers: None,
                    ports: vec![3306],
                    installed: true,
                    install_id: None,
                    web_url: None,
                    endpoint: None,
                }
            }
            fn start(&self) -> Result<ServiceInfo, AppError> {
                let on = lock(&self.active).clone().unwrap_or_default();
                lock(&self.log).push(format!("start:{on}"));
                if self.broken.contains(&on) {
                    return Err(AppError::ProcessSpawnFailed {
                        name: "MariaDB".to_string(),
                        reason: "the datadir needs crash recovery".to_string(),
                    });
                }
                self.running.store(true, Ordering::SeqCst);
                Ok(self.info())
            }
            fn stop(&self) -> Result<ServiceInfo, AppError> {
                lock(&self.log).push("stop".to_string());
                self.running.store(false, Ordering::SeqCst);
                Ok(self.info())
            }
        }

        struct Rig {
            ctx: Ctx,
            system: FakeProfiles,
            server: Arc<FakeServer>,
            log: Log,
        }

        impl Rig {
            fn calls(&self) -> Vec<String> {
                lock(&self.log).clone()
            }
            fn active(&self) -> Option<String> {
                lock(&self.system.active).clone()
            }
            fn running(&self) -> bool {
                self.server.running.load(Ordering::SeqCst)
            }
        }

        /// Profiles "Rezure" (p-1, active) and "Laragon" (p-2); the server
        /// running or not; `broken` profiles won't start.
        fn rig(running: bool, broken: &[&str], refuse: bool) -> Rig {
            let log: Log = Arc::new(Mutex::new(Vec::new()));
            let active = Arc::new(Mutex::new(Some("p-1".to_string())));
            let server = Arc::new(FakeServer {
                running: AtomicBool::new(running),
                active: Arc::clone(&active),
                broken: broken.iter().map(|id| id.to_string()).collect(),
                log: Arc::clone(&log),
            });
            let (ctx, _) = Ctx::for_test(ServiceManager::new(vec![server.clone()]));
            let system = FakeProfiles {
                profiles: vec![profile("p-1", "Rezure"), profile("p-2", "Laragon")],
                active,
                refuse,
                log: Arc::clone(&log),
            };
            Rig {
                ctx,
                system,
                server,
                log,
            }
        }

        #[test]
        fn a_switch_stops_points_and_starts_the_server() {
            let r = rig(true, &[], false);

            let result = switch_on(&r.ctx, &r.system, "Laragon", Actor::Ui).unwrap();

            assert!(result.running && result.start_error.is_none());
            assert_eq!(r.calls(), ["use_local", "stop", "select:p-2", "start:p-2"]);
            assert_eq!(r.active().as_deref(), Some("p-2"));
            let actions: Vec<(Domain, String)> = r
                .ctx
                .activity
                .after(0)
                .into_iter()
                .map(|e| (e.domain, e.action))
                .collect();
            assert_eq!(
                actions,
                [
                    (Domain::Services, "stop".to_string()),
                    (Domain::Services, "start".to_string()),
                    (Domain::DbProfiles, "switch".to_string()),
                ]
            );
            assert!(r.ctx.ops.holder(PROFILE_KEY).is_none());
        }

        /// There was a working database: a profile that won't start gives
        /// it back, and the switch is an error saying so.
        #[test]
        fn a_profile_that_wont_start_rolls_back_to_the_one_before() {
            let r = rig(true, &["p-2"], false);

            let err = switch_on(&r.ctx, &r.system, "p-2", Actor::Ui).unwrap_err();

            match &err {
                AppError::SwitchRolledBack { restored, reason } => {
                    assert_eq!(restored, "Rezure");
                    assert!(reason.contains("crash recovery"), "{reason}");
                }
                other => panic!("expected SwitchRolledBack, got {other:?}"),
            }
            assert_eq!(
                r.calls(),
                [
                    "use_local",
                    "stop",
                    "select:p-2",
                    "start:p-2",
                    "select:p-1",
                    "start:p-1"
                ]
            );
            assert_eq!(r.active().as_deref(), Some("p-1"));
            assert!(r.running());
            let switch = r.ctx.activity.after(0).pop().unwrap();
            assert!(matches!(switch.outcome, Outcome::Failed { .. }));
        }

        /// Nothing was running, so nothing to give back: the chosen profile
        /// stays chosen, and the start failure comes back in the result.
        #[test]
        fn with_no_server_before_a_failed_start_keeps_the_choice() {
            let r = rig(false, &["p-2"], false);

            let result = switch_on(&r.ctx, &r.system, "p-2", Actor::Ui).unwrap();

            assert!(!result.running);
            assert!(result.start_error.unwrap().contains("crash recovery"));
            assert_eq!(r.calls(), ["use_local", "select:p-2", "start:p-2"]);
            assert_eq!(r.active().as_deref(), Some("p-2"));
            assert!(!r.running());
        }

        /// The gate refuses before anything is touched: the server keeps
        /// running on the profile it had, and the Databases page keeps its
        /// target.
        #[test]
        fn a_refused_check_stops_nothing() {
            let r = rig(true, &[], true);

            let err = switch_on(&r.ctx, &r.system, "p-2", Actor::Ui).unwrap_err();

            assert!(matches!(err, AppError::EngineMismatch { .. }), "{err:?}");
            assert!(r.calls().is_empty());
            assert!(r.running());
            assert_eq!(r.active().as_deref(), Some("p-1"));
            let entries = r.ctx.activity.after(0);
            assert_eq!(entries.len(), 1);
            assert!(matches!(entries[0].outcome, Outcome::Failed { .. }));
        }

        #[test]
        fn an_unknown_profile_lists_the_ones_there_are() {
            let r = rig(true, &[], false);

            let err = switch_on(&r.ctx, &r.system, "xampp", Actor::Ui).unwrap_err();

            assert!(matches!(err, AppError::ProfileNotFound { .. }));
            assert!(r.calls().is_empty());
        }
    }

    mod inspect {
        use super::*;

        /// A throwaway install folder named `folder` under a fresh temp
        /// root, with `files` (relative path, contents) written into it.
        /// Removed when dropped.
        struct Install {
            root: PathBuf,
            dir: PathBuf,
        }

        impl Drop for Install {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.root);
            }
        }

        fn install(folder: &str, files: &[(&str, &str)]) -> Install {
            let root =
                std::env::temp_dir().join(format!("rezure-inspect-{}", uuid::Uuid::new_v4()));
            let dir = root.join(folder);
            for (path, contents) in files {
                let path = dir.join(path);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, contents).unwrap();
            }
            std::fs::create_dir_all(&dir).unwrap();
            Install { root, dir }
        }

        #[test]
        fn a_folder_with_a_config_reports_its_datadir_port_and_server() {
            let i = install(
                "mariadb-10.4.32-winx64",
                &[
                    ("bin/mysqld.exe", ""),
                    ("data/aria_log_control", ""),
                    (
                        "my.ini",
                        "[client]\nport=3307\n\n[mysqld]\n# datadir=C:/elsewhere\ndatadir=\"data\"\nport = 3308\n",
                    ),
                ],
            );

            let found = inspect_dir(&i.dir.display().to_string()).unwrap();

            assert_eq!(
                found.config_file,
                Some(i.dir.join("my.ini").display().to_string())
            );
            assert_eq!(
                found.datadir,
                Some(i.dir.join("data").display().to_string())
            );
            assert!(found.datadir_exists);
            assert_eq!(found.datadir_engine, Some(Engine::MariaDb));
            // The server's own section wins over the client's.
            assert_eq!(found.port, Some(3308));
            assert_eq!(
                found.binary_dir,
                Some(i.dir.join("bin").display().to_string())
            );
            // An empty stand-in has no version resource: the folder name.
            assert_eq!(found.binary_version.as_deref(), Some("10.4.32"));
            assert_eq!(found.binary_engine, Some(Engine::MariaDb));
            assert!(found.warnings.is_empty(), "{:?}", found.warnings);
        }

        #[test]
        fn a_folder_without_a_config_says_so() {
            let i = install("mysql-8.0.30-winx64", &[("bin/mysqld.exe", "")]);

            let found = inspect_dir(&i.dir.display().to_string()).unwrap();

            assert_eq!(found.config_file, None);
            assert_eq!(found.datadir, None);
            assert_eq!(found.binary_engine, Some(Engine::MySql));
            assert!(
                found.warnings.iter().any(|w| w.contains("no my.ini")),
                "{:?}",
                found.warnings
            );
        }

        #[test]
        fn a_missing_datadir_and_a_mismatched_engine_are_warned_about() {
            let missing = install(
                "mysql-8.0.30-winx64",
                &[
                    ("bin/mysqld.exe", ""),
                    ("my.ini", "[mysqld]\ndatadir=D:/no/such/rezure-datadir\n"),
                ],
            );
            let found = inspect_dir(&missing.dir.display().to_string()).unwrap();
            assert!(!found.datadir_exists);
            assert_eq!(found.datadir_engine, None);
            assert!(
                found.warnings.iter().any(|w| w.contains("doesn't exist")),
                "{:?}",
                found.warnings
            );

            let mismatched = install(
                "mariadb-10.11.6-winx64",
                &[
                    ("bin/mysqld.exe", ""),
                    ("data/mysql.ibd", ""),
                    ("my.ini", "[mysqld]\ndatadir=data\n"),
                ],
            );
            let found = inspect_dir(&mismatched.dir.display().to_string()).unwrap();
            assert_eq!(found.datadir_engine, Some(Engine::MySql));
            assert!(
                found.warnings.iter().any(|w| w.contains("can't open")),
                "{:?}",
                found.warnings
            );
        }

        #[test]
        fn only_an_existing_full_path_is_inspected() {
            for path in ["mysql-8.0.30", r"C:\no\such\rezure-folder", ""] {
                let err = inspect_dir(path).unwrap_err();
                assert!(
                    matches!(err, AppError::NotAFolder { .. }),
                    "{path}: {err:?}"
                );
            }
        }
    }
}
