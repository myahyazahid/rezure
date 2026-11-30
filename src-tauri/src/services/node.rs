//! Which Node.js version is active — globally, and per-project — and where
//! its `node.exe` lives on disk.
//!
//! Installing is [`super::node_catalog`]'s job; this module is what makes an
//! installed version *usable*: which one is the global default, and the
//! folder that has to go on `PATH` for a spawned process to resolve `node`/
//! `npm`/`npx` as that version.
//!
//! # Why this isn't a pool like `services::php_pool`
//!
//! PHP runs as a persistent FastCGI responder that nginx proxies every
//! request through, so two projects on different PHP versions need two
//! concurrently-running processes on two different ports — hence the pool.
//!
//! Node has no shared runtime to pool. Every process that needs it — a
//! terminal opened from a project card, `npm install`, a project's dev
//! server (`services::dev_servers`) — is that project's own, so "using a
//! specific version for a project" only means resolving the right
//! `node.exe`/`npm` at the moment something is spawned, by putting that
//! version's folder first on the *child process's* `PATH`. A dev server does
//! get a port and a `ServiceManager` entry, but per project, not per version.
//! See [`terminal_bin_dir`], `services::launcher::open_terminal` and
//! `services::dev_servers`.
//!
//! # Global active vs. per-project pin
//!
//! Same relationship as PHP: the global active version (this module) is what
//! a project uses when it hasn't pinned its own (`ProjectInfo::node_version`,
//! `NULL` in SQLite). Processes Rezure spawns for a project get the right
//! version through their own `PATH`; every other terminal gets the active
//! one through the `current\node` link, which rides on "Use Rezure's PHP
//! everywhere" (`services::php_path::Tool::Node`).

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde::Serialize;

use super::binaries::{self, InstalledRuntime};
use super::resolve;
use super::runtime::{self, Runtime};
use crate::services::activity::Actor;
use crate::services::ctx::Ctx;
use crate::utils::error::AppError;

const FAMILY: &str = "node";
const EXE: &str = "node.exe";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeVersionStatus {
    /// The version string doubles as the id — same reasoning as
    /// `services::php::PhpVersionStatus`.
    pub id: String,
    pub version: String,
    pub installed: bool,
    pub active: bool,
    /// False for versions dropped into the user's own `bin` folder.
    pub managed: bool,
    pub path: String,
    /// The npm version shipped alongside this `node.exe`, read from disk by
    /// [`npm_version_in`]. `None` when it can't be read — a hand-dropped
    /// build without npm, or a damaged install.
    pub npm: Option<String>,
}

/// The installed Node.js version `version` names: exactly, or as the one
/// installed version it's the start of (`20` for 20.11.1). An error lists the installed
/// versions, or says which ones a short version fits — see
/// `services::resolve`.
pub fn resolve_installed(version: &str) -> Result<InstalledRuntime, AppError> {
    resolve::version(
        "Node.js version",
        version,
        installed()
            .into_iter()
            .map(|runtime| (runtime.version.clone(), runtime))
            .collect(),
        |version, available| AppError::NodeVersionNotFound { version, available },
    )
}

/// The error for `version` not being installed, listing the versions that
/// are.
pub fn not_installed(version: &str) -> AppError {
    AppError::NodeVersionNotFound {
        version: version.to_string(),
        available: installed()
            .into_iter()
            .map(|runtime| runtime.version)
            .collect(),
    }
}

/// Every Node.js version currently on disk, newest first.
pub fn installed() -> Vec<InstalledRuntime> {
    binaries::discover(FAMILY, EXE)
}

fn active_cell() -> &'static Mutex<String> {
    static ACTIVE: OnceLock<Mutex<String>> = OnceLock::new();
    ACTIVE.get_or_init(|| Mutex::new(String::new()))
}

/// The active version, resolved against an *already-taken* snapshot — same
/// self-healing shape as `services::php::active_from`: falls back to the
/// newest installed version when the stored choice is stale (deleted, or
/// nothing was ever installed when the app started).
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

/// Empty when nothing is installed — callers that need "is there an active
/// version at all" check for that rather than treating it as an error, same
/// as `services::php::active_id`.
pub fn active_id() -> String {
    active_from(&installed())
}

/// Switches the global active version. Rejects anything not on disk.
pub fn set_active(version: &str) -> Result<Vec<NodeVersionStatus>, AppError> {
    if !installed().iter().any(|runtime| runtime.version == version) {
        return Err(not_installed(version));
    }
    *crate::utils::sync::lock(active_cell()) = version.to_string();
    Ok(list())
}

pub fn list() -> Vec<NodeVersionStatus> {
    let present = installed();
    let active = active_from(&present);
    present
        .into_iter()
        .map(|runtime| NodeVersionStatus {
            npm: runtime.exe.parent().and_then(npm_version_in),
            active: runtime.version == active,
            id: runtime.version.clone(),
            version: runtime.version,
            installed: true,
            managed: runtime.managed,
            path: runtime.dir.display().to_string(),
        })
        .collect()
}

/// The npm version bundled next to a `node.exe` in `bin_dir` — the Windows
/// zip ships npm as `node_modules/npm/`, so its own `package.json` is the
/// same answer `npm -v` would give, without spawning a process per version
/// every time the Switch page lists them.
///
/// `None` for anything unreadable: this is a display detail, so a missing
/// or malformed file just hides it rather than failing the whole listing.
pub fn npm_version_in(bin_dir: &Path) -> Option<String> {
    let manifest = bin_dir
        .join("node_modules")
        .join("npm")
        .join("package.json");
    let body = std::fs::read_to_string(manifest).ok()?;
    let parsed: serde_json::Value = serde_json::from_str(&body).ok()?;
    parsed
        .get("version")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
}

/// The folder holding a specific version's `node.exe` — and, alongside it in
/// the same Windows distribution, `npm`/`npm.cmd`/`npx`/`npx.cmd`. This is
/// what `services::launcher::open_terminal` prepends to a spawned terminal's
/// `PATH`, not [`installed`]'s `dir` (which, for Node's nested archive
/// layout, is one level above where the executables actually sit).
pub fn bin_dir_for(version: &str) -> Result<PathBuf, AppError> {
    installed()
        .into_iter()
        .find(|runtime| runtime.version == version)
        .and_then(|runtime| runtime.exe.parent().map(Path::to_path_buf))
        .ok_or_else(|| not_installed(version))
}

/// The folder that should go first on a project terminal's `PATH` — the
/// project's own pinned version if it has one, otherwise the global active
/// version. `None` when that version's build isn't actually on disk any
/// more, or when nothing is installed at all: either way, opening a plain
/// terminal with the ambient `PATH` is the right fallback, not a failed
/// command.
pub fn terminal_bin_dir(pinned: Option<&str>) -> Option<PathBuf> {
    let version = match pinned {
        Some(version) => version.to_string(),
        None => Some(active_id()).filter(|active| !active.is_empty())?,
    };
    bin_dir_for(&version).ok()
}

/// Switches the global active Node.js version — see
/// `runtime::switch_active`. There's no service to restart: what changes is
/// what a project terminal that hasn't pinned its own version resolves
/// `node`/`npm`/`npx` as, and, when "Use Rezure's PHP everywhere" is on, the
/// `current\node` link every other terminal goes through.
pub fn switch_active(
    ctx: &Ctx,
    version: &str,
    actor: Actor,
) -> Result<Vec<NodeVersionStatus>, AppError> {
    runtime::switch_active(ctx, Runtime::Node, version, actor)?;
    Ok(list())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A non-empty list always has exactly one active entry — the flag and
    /// the list have to come from the same scan for that to hold. Mirrors
    /// `services::php`'s equivalent test.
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

    #[test]
    fn every_listed_version_is_installed_by_definition() {
        assert!(list().iter().all(|v| v.installed));
    }

    #[test]
    fn set_active_rejects_a_version_that_isnt_on_disk() {
        let err = set_active("0.0.0-not-installed").unwrap_err();
        assert!(matches!(err, AppError::NodeVersionNotFound { .. }));
    }

    #[test]
    fn bin_dir_for_rejects_a_version_that_isnt_on_disk() {
        assert!(matches!(
            bin_dir_for("0.0.0-not-installed"),
            Err(AppError::NodeVersionNotFound { .. })
        ));
    }

    fn scratch_bin_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("rezure-test-node-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("node_modules").join("npm")).unwrap();
        dir
    }

    #[test]
    fn npm_version_is_read_from_the_bundled_package_json() {
        let dir = scratch_bin_dir("npm-ok");
        std::fs::write(
            dir.join("node_modules").join("npm").join("package.json"),
            r#"{ "name": "npm", "version": "10.9.0" }"#,
        )
        .unwrap();

        assert_eq!(npm_version_in(&dir).as_deref(), Some("10.9.0"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_or_malformed_npm_manifest_hides_the_detail_instead_of_failing() {
        let dir = scratch_bin_dir("npm-bad");
        assert_eq!(npm_version_in(&dir), None);

        std::fs::write(
            dir.join("node_modules").join("npm").join("package.json"),
            "not json",
        )
        .unwrap();
        assert_eq!(npm_version_in(&dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What the Switch page will actually show, against real disk state, and
    /// where a terminal's `PATH` would point for each version. Run with:
    /// `cargo test --lib services::node::tests::print_installed -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn print_installed() {
        for version in list() {
            let bin_dir = bin_dir_for(&version.version).unwrap();
            println!(
                "{:10} npm={:?} active={:5} managed={:5} bin_dir={}",
                version.version,
                version.npm,
                version.active,
                version.managed,
                bin_dir.display()
            );
        }
    }
}
