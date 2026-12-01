//! Which PHP versions are installed, which one is active, and how new ones
//! get there.
//!
//! There are two ways in, and they meet on the filesystem rather than in a
//! registry:
//!
//! 1. **Install from the catalog** — Rezure downloads a build from php.net
//!    (see [`super::php_catalog`]), checksum-verifies it, and extracts it
//!    into `binaries::install_root()/php/<version>/`.
//! 2. **Drop it in** — the user unpacks a build they downloaded themselves
//!    into `binaries::user_bin_root()/php/<anything>/`, Laragon-style.
//!
//! Both are found by the same [`binaries::discover`] scan, so neither needs
//! to register anything and deleting a folder is a complete uninstall. The
//! only difference Rezure keeps track of is `managed`: a dropped-in build
//! never passed a checksum, and the UI says so.
//!
//! The active version is process-wide in-memory state (a `OnceLock<Mutex<_>>`
//! rather than a manager threaded through every call). [`switch_active`]
//! mirrors a switch into `config::settings::Settings::active_php_version`,
//! and `lib.rs`'s setup restores it on the next launch — if that version is
//! no longer installed, [`active_from`]'s self-healing fallback picks the
//! newest one instead.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};

use serde::Serialize;

use super::binaries::{self, ArchiveInstall, InstalledRuntime};
use super::php_catalog;
use super::php_ini;
use super::resolve;
use crate::services::activity::{Actor, Domain};
use crate::services::ctx::Ctx;
use crate::services::installs;
use crate::services::progress::Progress;
use crate::services::runtime::{self, Runtime};
use crate::utils::command::HiddenWindow;
use crate::utils::error::AppError;

const FAMILY: &str = "php";
const EXE: &str = "php.exe";

/// The id of the default PHP service, the one serving the active version.
/// A version a project pins gets its own: `php_pool::service_id`.
pub const SERVICE_ID: &str = "php";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PhpVersionStatus {
    /// The version string doubles as the id — with versions discovered on
    /// disk rather than listed in a fixed manifest, there's no other stable
    /// handle to use.
    pub id: String,
    pub version: String,
    pub installed: bool,
    pub active: bool,
    /// False for versions dropped into the user's own `bin` folder — those
    /// were never checksum-verified by Rezure.
    pub managed: bool,
    /// Folder this version lives in, shown as a tooltip so it's obvious
    /// which copy is which.
    pub path: String,
}

/// The installed PHP version `version` names: exactly, or as the one
/// installed version it's the start of (`8.3` for 8.3.20). An error lists the installed
/// versions, or says which ones a short version fits — see
/// `services::resolve`.
pub fn resolve_installed(version: &str) -> Result<InstalledRuntime, AppError> {
    resolve::version(
        "PHP version",
        version,
        installed()
            .into_iter()
            .map(|runtime| (runtime.version.clone(), runtime))
            .collect(),
        |version, available| AppError::PhpVersionNotFound { version, available },
    )
}

/// The error for `version` not being installed, listing the versions that
/// are.
pub fn not_installed(version: &str) -> AppError {
    AppError::PhpVersionNotFound {
        version: version.to_string(),
        available: installed()
            .into_iter()
            .map(|runtime| runtime.version)
            .collect(),
    }
}

/// Every PHP version currently on disk, newest first.
pub fn installed() -> Vec<InstalledRuntime> {
    binaries::discover(FAMILY, EXE)
}

fn active_cell() -> &'static Mutex<String> {
    static ACTIVE: OnceLock<Mutex<String>> = OnceLock::new();
    ACTIVE.get_or_init(|| Mutex::new(String::new()))
}

/// The active version, resolved against an *already-taken* snapshot.
///
/// Callers that also need the list pass their own scan in rather than
/// triggering a second one. Two scans can disagree — a folder in the
/// drop-in root can appear or vanish between them — and when they do, the
/// version marked active is one the list doesn't contain, so the UI shows
/// an installed PHP with nothing active. Resolving both from one snapshot
/// makes that impossible rather than unlikely.
///
/// Self-healing on top of that: the stored choice goes stale in ways
/// nothing notifies us about (the user deletes a folder, or installs their
/// first version after the app started with none), so it's checked against
/// the snapshot and falls back to the newest installed version, writing
/// that choice back.
fn active_from(present: &[InstalledRuntime]) -> String {
    let mut cell = crate::utils::sync::lock(active_cell());

    if present.iter().any(|runtime| runtime.version == *cell) {
        return cell.clone();
    }

    let fallback = present
        .first()
        .map(|runtime| runtime.version.clone())
        .unwrap_or_default();
    *cell = fallback.clone();
    fallback
}

pub fn active_id() -> String {
    active_from(&installed())
}

/// The active version's `php.exe`.
pub fn active_exe() -> Result<PathBuf, AppError> {
    let present = installed();
    let active = active_from(&present);
    if active.is_empty() {
        return Err(AppError::BinaryNotInstalled("PHP".to_string()));
    }
    present
        .into_iter()
        .find(|runtime| runtime.version == active)
        .map(|runtime| runtime.exe)
        .ok_or_else(|| not_installed(&active))
}

/// A specific version's own `php.exe`, regardless of which one is active —
/// what a pooled, per-project `php-cgi` instance resolves against (see
/// `services::php_pool`), as opposed to [`active_exe`], which always
/// follows the global switch.
pub fn exe_for(version: &str) -> Result<PathBuf, AppError> {
    installed()
        .into_iter()
        .find(|runtime| runtime.version == version)
        .map(|runtime| runtime.exe)
        .ok_or_else(|| not_installed(version))
}

/// The `php.exe` a project with this pin is served by: the pinned version
/// while it's still installed, the active one otherwise — the same fallback
/// `php_pool::port_for_project` gives the web side.
fn exe_for_project(pinned: Option<&str>) -> Option<PathBuf> {
    pinned
        .and_then(|version| exe_for(version).ok())
        .or_else(|| active_exe().ok())
}

/// The folder that goes first on a project terminal's `PATH`, so `php` (and
/// a global `composer`, which calls whatever `php` is on `PATH`) runs on the
/// same version the project's site is served by — see [`exe_for_project`].
/// `None` only when no PHP is installed at all.
///
/// Heals that folder's `php.ini` on the way, as `php_path::sync` does for the
/// version it exposes: a build dropped into the user's `bin` folder by hand
/// never got one, and without it `php` loads no extensions at all.
pub fn terminal_bin_dir(pinned: Option<&str>) -> Option<PathBuf> {
    let dir = exe_for_project(pinned)?.parent()?.to_path_buf();
    write_cli_php_ini(&dir);
    Some(dir)
}

/// Switches the active version. Rejects anything not on disk — installing
/// is a separate, explicit step.
pub fn set_active(version: &str) -> Result<Vec<PhpVersionStatus>, AppError> {
    if !installed().iter().any(|runtime| runtime.version == version) {
        return Err(not_installed(version));
    }
    *crate::utils::sync::lock(active_cell()) = version.to_string();
    Ok(list())
}

pub fn list() -> Vec<PhpVersionStatus> {
    let present = installed();
    let active = active_from(&present);
    present
        .into_iter()
        .map(|runtime| PhpVersionStatus {
            active: runtime.version == active,
            id: runtime.version.clone(),
            version: runtime.version,
            installed: true,
            managed: runtime.managed,
            path: runtime.dir.display().to_string(),
        })
        .collect()
}

/// Downloads and installs a version from php.net's catalog.
pub async fn install(
    progress: &Progress,
    version: &str,
) -> Result<Vec<PhpVersionStatus>, AppError> {
    if installed().iter().any(|runtime| runtime.version == version) {
        return Ok(list());
    }

    let release = php_catalog::find(version).await?;
    let dest_dir = binaries::install_root()?
        .join(FAMILY)
        .join(&release.version);
    let php_dir = dest_dir.clone();

    binaries::install_archive(
        progress,
        &ArchiveInstall {
            id: &release.version,
            label: "PHP",
            download_url: &release.download_url,
            sha256: &release.sha256,
            dest_dir,
            exe_relative_path: EXE,
            keep: &[],
        },
    )
    .await?;

    write_cli_php_ini(&php_dir);
    Ok(list())
}

/// Registers a PHP build the user downloaded themselves by copying it into
/// the drop-in folder.
///
/// A copy, not a reference: the scan-the-folder model stays true — a
/// version *is* a folder under one of the two roots, with no separate list
/// of external paths to keep in sync. Copying also leaves the user's
/// original download alone.
pub async fn add_from_folder(source: PathBuf) -> Result<Vec<PhpVersionStatus>, AppError> {
    tokio::task::spawn_blocking(move || add_from_folder_blocking(&source))
        .await
        .map_err(|e| AppError::Io(format!("copy task panicked: {e}")))??;
    Ok(list())
}

fn add_from_folder_blocking(source: &Path) -> Result<(), AppError> {
    // Accept either the folder holding `php.exe` or a parent one level up,
    // since an extracted zip often nests everything in its own folder and
    // picking the outer one is the easy mistake to make.
    let root = locate_php_root(source).ok_or_else(|| {
        AppError::Io(format!(
            "no php.exe in {} (or one folder below it)",
            source.display()
        ))
    })?;

    let version = read_php_version(&root.join(EXE))?;
    let dest = binaries::user_bin_root()?.join(FAMILY).join(&version);
    if dest.join(EXE).is_file() {
        return Err(AppError::PhpVersionAlreadyInstalled(version));
    }

    std::fs::create_dir_all(&dest)
        .map_err(|e| AppError::Io(format!("could not create {}: {e}", dest.display())))?;

    if let Err(err) = copy_dir(&root, &dest) {
        // Half a PHP install would read as a real version on the next scan.
        let _ = std::fs::remove_dir_all(&dest);
        return Err(err);
    }

    write_cli_php_ini(&dest);
    Ok(())
}

/// Gives a freshly installed version the `php.ini` the official zip leaves
/// out, so `php` from a terminal has its extensions from the first run —
/// without it, PHP loads none at all and Laravel reports "could not find
/// driver" the moment a project talks to MySQL.
///
/// Best-effort: an install that produced a working `php.exe` is a
/// successful install, and [`super::php_path::sync`] writes the ini again
/// on the next switch if this didn't take.
fn write_cli_php_ini(php_dir: &Path) {
    match php_ini::ensure_cli_php_ini(php_dir) {
        Ok(Some(path)) => log::info!("wrote {}", path.display()),
        Ok(None) => {}
        Err(err) => log::warn!("could not write php.ini in {}: {err}", php_dir.display()),
    }
}

fn locate_php_root(source: &Path) -> Option<PathBuf> {
    if source.join(EXE).is_file() {
        return Some(source.to_path_buf());
    }
    std::fs::read_dir(source)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|child| child.join(EXE).is_file())
}

/// Asks the binary itself what version it is, rather than trusting the
/// folder name — a hand-renamed folder would otherwise install a version
/// under the wrong number and silently mislabel every switch after it.
fn read_php_version(exe: &Path) -> Result<String, AppError> {
    let output = Command::new(exe)
        .args(["-r", "echo PHP_VERSION;"])
        .hidden()
        .output()
        .map_err(|e| AppError::Io(format!("could not run {}: {e}", exe.display())))?;

    if !output.status.success() {
        return Err(AppError::Io(format!(
            "{} isn't a working PHP binary",
            exe.display()
        )));
    }

    let version = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if version.is_empty() || !version.starts_with(|c: char| c.is_ascii_digit()) {
        return Err(AppError::Io(format!(
            "{} reported an unreadable version: {version:?}",
            exe.display()
        )));
    }
    Ok(version)
}

fn copy_dir(from: &Path, to: &Path) -> Result<(), AppError> {
    let entries = std::fs::read_dir(from)
        .map_err(|e| AppError::Io(format!("could not read {}: {e}", from.display())))?;

    for entry in entries {
        let entry = entry.map_err(|e| AppError::Io(e.to_string()))?;
        let source = entry.path();
        let dest = to.join(entry.file_name());

        if source.is_dir() {
            std::fs::create_dir_all(&dest)
                .map_err(|e| AppError::Io(format!("could not create {}: {e}", dest.display())))?;
            copy_dir(&source, &dest)?;
        } else {
            std::fs::copy(&source, &dest)
                .map_err(|e| AppError::Io(format!("could not copy to {}: {e}", dest.display())))?;
        }
    }
    Ok(())
}

/// Deletes an installed version's folder.
pub fn remove(version: &str) -> Result<Vec<PhpVersionStatus>, AppError> {
    let runtime = installed()
        .into_iter()
        .find(|runtime| runtime.version == version)
        .ok_or_else(|| not_installed(version))?;

    std::fs::remove_dir_all(&runtime.dir)
        .map_err(|e| AppError::Io(format!("could not remove {}: {e}", runtime.dir.display())))?;

    // `active_id` re-picks on its own once the folder is gone.
    Ok(list())
}

/// What a PHP switch did, beyond changing the active version — the Switch
/// page's answer.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PhpSwitchResult {
    pub versions: Vec<PhpVersionStatus>,
    /// True when the running PHP service was restarted onto the new version.
    /// False when it wasn't running — there was nothing to reload.
    pub restarted: bool,
    /// Set when the restart itself failed. Reported *beside* the result
    /// rather than as a failed command: the switch already happened, so
    /// returning an error would leave the UI showing the old version as
    /// active while the backend had already moved on. The user needs to see
    /// both — the version changed, and PHP is now down.
    pub restart_error: Option<String>,
}

/// Switches the active PHP version, and restarts a running PHP service so
/// the change takes effect immediately — see `runtime::switch_active`.
///
/// Only PHP is restarted: nginx reaches its workers over
/// `127.0.0.1:9100–9103` (`php_pool::DEFAULT_BASE_PORT`) per request and
/// reconnects on its own once the new processes have rebound those ports, so
/// bouncing nginx too would drop live requests for nothing.
pub fn switch_active(ctx: &Ctx, version: &str, actor: Actor) -> Result<PhpSwitchResult, AppError> {
    let outcome = runtime::switch_active(ctx, Runtime::Php, version, actor)?;
    Ok(PhpSwitchResult {
        versions: list(),
        restarted: outcome.restarted,
        restart_error: outcome.restart_error.map(|err| err.to_string()),
    })
}

/// Installs PHP `version` from php.net's catalog — see [`install`] —
/// holding its install key, with a `Progress` for `actor`.
pub async fn install_version(
    ctx: &Ctx,
    version: &str,
    actor: Actor,
) -> Result<Vec<PhpVersionStatus>, AppError> {
    installs::run(
        ctx,
        FAMILY,
        version,
        Domain::Php,
        actor,
        |progress| async move { install(&progress, version).await },
    )
    .await
}

/// Deletes the installed PHP version `version` names — see [`remove`] —
/// holding its install key, so it can't go while it's being installed.
pub fn remove_version(
    ctx: &Ctx,
    version: &str,
    actor: Actor,
) -> Result<Vec<PhpVersionStatus>, AppError> {
    let version = resolve_installed(version)?.version;
    installs::remove(ctx, FAMILY, &version, Domain::Php, actor, || {
        remove(&version)
    })
}

/// The drop-in folder for PHP builds the user unpacks themselves.
pub fn drop_in_dir() -> Result<PathBuf, AppError> {
    Ok(binaries::user_bin_root()?.join(FAMILY))
}

/// Opens [`drop_in_dir`] in Explorer, creating it first if needed.
pub fn open_drop_in_dir() -> Result<(), AppError> {
    let dir = drop_in_dir()?;
    std::fs::create_dir_all(&dir)
        .map_err(|e| AppError::Io(format!("could not create {}: {e}", dir.display())))?;
    tauri_plugin_opener::open_path(dir.display().to_string(), None::<&str>).map_err(|e| {
        AppError::OpenFailed {
            target: "the PHP folder".to_string(),
            reason: e.to_string(),
        }
    })
}

/// Opens the shared PHP settings folder (`conf.d`) in Explorer, creating it
/// first if needed — see `php_ini::ensure_conf_d`.
pub fn open_config_dir() -> Result<(), AppError> {
    let dir = php_ini::ensure_conf_d()?;
    tauri_plugin_opener::open_path(dir.display().to_string(), None::<&str>).map_err(|e| {
        AppError::OpenFailed {
            target: "the PHP settings folder".to_string(),
            reason: e.to_string(),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A non-empty list always has exactly one active entry — the flag and
    /// the list have to come from the same scan for that to hold.
    #[test]
    fn a_non_empty_list_always_has_exactly_one_active_version() {
        let versions = list();
        let active = versions.iter().filter(|v| v.active).count();
        if versions.is_empty() {
            assert_eq!(active, 0);
        } else {
            assert_eq!(active, 1, "installed versions: {versions:?}");
        }
    }

    /// The regression this guards: resolving the active version from one
    /// snapshot and building the list from another lets a folder appear or
    /// disappear in between, leaving every entry inactive.
    #[test]
    fn the_active_version_is_resolved_from_the_snapshot_it_is_listed_with() {
        let present = installed();
        let active = active_from(&present);
        if present.is_empty() {
            assert!(active.is_empty());
        } else {
            assert!(
                present.iter().any(|runtime| runtime.version == active),
                "the active version must be one of the versions it was chosen from"
            );
        }
    }

    #[test]
    fn every_listed_version_is_installed_by_definition() {
        assert!(list().iter().all(|v| v.installed));
    }

    #[test]
    fn set_active_rejects_a_version_that_isnt_on_disk() {
        let err = set_active("1.0.0-not-installed").unwrap_err();
        assert!(matches!(err, AppError::PhpVersionNotFound { .. }));
    }

    /// A pin to a version that's since been removed must behave like no pin,
    /// not like "no PHP" — otherwise the terminal would drop to whatever
    /// `php` is on the system PATH while the site keeps running on Rezure's.
    #[test]
    fn a_stale_pin_falls_back_to_the_active_version() {
        assert_eq!(
            exe_for_project(Some("1.0.0-not-installed")),
            active_exe().ok()
        );
        assert_eq!(exe_for_project(None), active_exe().ok());
    }

    #[test]
    fn a_pin_to_an_installed_version_wins_over_the_active_one() {
        for runtime in installed() {
            assert_eq!(
                exe_for_project(Some(&runtime.version)),
                exe_for(&runtime.version).ok()
            );
        }
    }

    #[test]
    fn remove_rejects_a_version_that_isnt_on_disk() {
        assert!(matches!(
            remove("1.0.0-not-installed"),
            Err(AppError::PhpVersionNotFound { .. })
        ));
    }

    #[test]
    fn adding_a_folder_with_no_php_exe_is_a_clear_error() {
        let empty = std::env::temp_dir().join(format!("rezure-test-nophp-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&empty);
        let err = add_from_folder_blocking(&empty).unwrap_err();
        assert!(
            format!("{err}").contains("php.exe"),
            "the message must name what was missing, got: {err}"
        );
        let _ = std::fs::remove_dir_all(&empty);
    }

    /// What the Switch page will actually show, against real disk state.
    /// Run with:
    /// `cargo test --lib services::php::tests::print_installed -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn print_installed() {
        for version in list() {
            println!(
                "{:8} active={:5} managed={:5} {}",
                version.version, version.active, version.managed, version.path
            );
        }
    }

    /// Reads the version out of a really-installed PHP. Run with:
    /// `cargo test --lib services::php::tests::reads_the_version_from_a_real_binary -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn reads_the_version_from_a_real_binary() {
        let Some(runtime) = installed().into_iter().next() else {
            println!("no PHP installed - nothing to check");
            return;
        };
        let reported = read_php_version(&runtime.exe).unwrap();
        println!("{} reports {reported}", runtime.exe.display());
        assert_eq!(
            reported, runtime.version,
            "the folder name and the binary must agree"
        );
    }
}
