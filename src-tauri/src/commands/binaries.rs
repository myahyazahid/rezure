use tauri::AppHandle;

use crate::services::activity::Actor;
use crate::services::binaries::{self, BinaryStatus, InstalledVersionStatus};
use crate::services::ctx::Ctx;
use crate::services::installs;
use crate::services::mariadb_catalog::{self, MariaDbRelease};
use crate::services::msi;
use crate::utils::error::AppError;

#[tauri::command]
pub fn list_binaries() -> Vec<BinaryStatus> {
    binaries::list_status()
}

/// Installs a package by id — a portable zip from `binaries::MANIFEST`, one
/// of the Windows installers in `services::msi`, or `postgres`: the newest
/// PostgreSQL — see `installs::install_binary`. `accept_license` is only
/// ever sent after the user ticked the box beside the license link.
#[tauri::command]
pub async fn install_binary(
    app: AppHandle,
    id: String,
    accept_license: Option<bool>,
) -> Result<BinaryStatus, AppError> {
    installs::install_binary(
        &Ctx::from_app(&app)?,
        &id,
        accept_license.unwrap_or(false),
        Actor::Ui,
    )
    .await
}

/// Every SQL Server LocalDB release Rezure offers, with which are installed
/// and which one its instance runs on — for the Switch page and Install
/// version. Reading the instance spawns `SqlLocalDB`, hence off the runtime.
#[tauri::command]
pub async fn list_localdb_releases() -> Result<Vec<msi::LocalDbRelease>, AppError> {
    tokio::task::spawn_blocking(msi::localdb_releases)
        .await
        .map_err(|e| AppError::Io(format!("background task panicked: {e}")))
}

/// Every MariaDB version currently on disk — the same scan
/// `db_profiles::installed_binaries` uses to resolve a profile's server
/// binary, exposed here for the Switch page's version dropdown.
#[tauri::command]
pub fn list_mariadb_versions() -> Vec<InstalledVersionStatus> {
    binaries::discover_status("mariadb", "mysqld.exe")
}

/// The MariaDB versions Rezure can install, across every branch it knows
/// about. Hits the network on first use, then serves a cached copy until
/// `refresh` is set — same caching contract as `list_php_catalog`.
#[tauri::command]
pub async fn list_mariadb_catalog(refresh: bool) -> Result<Vec<MariaDbRelease>, AppError> {
    mariadb_catalog::list(refresh).await
}

/// Downloads a MariaDB version, verifies it against the checksum MariaDB's
/// own release index reports, and installs it into `bin/mariadb/<version>/`
/// — where `db_profiles::installed_binaries` already looks, so a profile
/// can be pointed at it immediately.
#[tauri::command]
pub async fn install_mariadb_version(app: AppHandle, version: String) -> Result<(), AppError> {
    mariadb_catalog::install_version(&Ctx::from_app(&app)?, &version, Actor::Ui).await
}
