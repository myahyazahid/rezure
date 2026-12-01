//! Thin glue between the Switch page and `services::php` /
//! `services::php_catalog`.

use std::path::PathBuf;

use tauri::AppHandle;

use crate::services::activity::Actor;
use crate::services::ca_bundle::{self, CaBundleStatus};
use crate::services::ctx::Ctx;
use crate::services::doctor::{self, ProjectDiagnosis, TlsCheck};
use crate::services::php::{self, PhpSwitchResult, PhpVersionStatus};
use crate::services::php_catalog::{self, PhpRelease};
use crate::services::php_ext::{self, ExtensionStatus};
use crate::services::php_ext_toggle::{self, ExtensionToggle, ToggleOutcome};
use crate::services::php_ini;
use crate::services::php_path::{self, PhpPathStatus};
use crate::utils::error::AppError;

fn joined(e: tokio::task::JoinError) -> AppError {
    AppError::Io(format!("background task panicked: {e}"))
}

/// The PHP versions on disk — downloaded by Rezure or dropped into the
/// user's own `bin` folder, which are equally installed as far as this is
/// concerned.
#[tauri::command]
pub fn list_php_versions() -> Vec<PhpVersionStatus> {
    php::list()
}

/// Switches the active PHP version and restarts a running PHP service on
/// it — see `php::switch_active`. Off the async runtime, since a restart
/// can take a moment.
#[tauri::command]
pub async fn set_active_php_version(
    id: String,
    app: AppHandle,
) -> Result<PhpSwitchResult, AppError> {
    let ctx = Ctx::from_app(&app)?;
    tokio::task::spawn_blocking(move || php::switch_active(&ctx, &id, Actor::Ui))
        .await
        .map_err(joined)?
}

/// The versions php.net currently publishes for Windows. Hits the network
/// on first use, then serves a cached copy until `refresh` is set.
#[tauri::command]
pub async fn list_php_catalog(refresh: bool) -> Result<Vec<PhpRelease>, AppError> {
    php_catalog::list(refresh).await
}

#[tauri::command]
pub async fn install_php_version(
    app: AppHandle,
    version: String,
) -> Result<Vec<PhpVersionStatus>, AppError> {
    php::install_version(&Ctx::from_app(&app)?, &version, Actor::Ui).await
}

/// Copies a PHP build the user downloaded themselves into the drop-in
/// folder, reading its real version out of the binary.
#[tauri::command]
pub async fn add_php_from_folder(path: String) -> Result<Vec<PhpVersionStatus>, AppError> {
    php::add_from_folder(PathBuf::from(path)).await
}

#[tauri::command]
pub async fn remove_php_version(
    version: String,
    app: AppHandle,
) -> Result<Vec<PhpVersionStatus>, AppError> {
    let ctx = Ctx::from_app(&app)?;
    tokio::task::spawn_blocking(move || php::remove_version(&ctx, &version, Actor::Ui))
        .await
        .map_err(joined)?
}

/// The drop-in folder's path, shown on the Switch page so it can be found
/// without digging through docs.
#[tauri::command]
pub fn php_drop_in_dir() -> Result<String, AppError> {
    Ok(php::drop_in_dir()?.display().to_string())
}

/// Creates the drop-in folder if needed and opens it in Explorer.
#[tauri::command]
pub fn open_php_drop_in_dir() -> Result<(), AppError> {
    php::open_drop_in_dir()
}

/// Which PECL extensions Rezure can add to this PHP version, and which are
/// already there.
#[tauri::command]
pub async fn php_extensions(php_version: String) -> Result<Vec<ExtensionStatus>, AppError> {
    tokio::task::spawn_blocking(move || php_ext::status_for(&php_version))
        .await
        .map_err(joined)?
}

/// Downloads a PECL extension, verifies it against its pinned checksum, and
/// installs it into that PHP version.
///
/// Returns the refreshed list rather than a bare `Ok`, so the UI can't end up
/// showing a stale "not installed" next to an extension that now is.
#[tauri::command]
pub async fn install_php_extension(
    app: AppHandle,
    id: String,
    php_version: String,
) -> Result<Vec<ExtensionStatus>, AppError> {
    php_ext::install_extension(&Ctx::from_app(&app)?, &id, &php_version, Actor::Ui).await
}

/// Every bundled extension Rezure knows about, for one PHP version: whether
/// it's on right now, whether that's the default or a user override, and
/// whether the build even ships the DLL. Distinct from [`php_extensions`],
/// which is about PECL extensions the zip doesn't ship at all.
#[tauri::command]
pub async fn list_bundled_php_extensions(
    php_version: String,
) -> Result<Vec<ExtensionToggle>, AppError> {
    tokio::task::spawn_blocking(move || php_ext_toggle::status_for(&php_version))
        .await
        .map_err(joined)?
}

/// Turns one bundled extension on or off for a PHP version — see
/// `php_ext_toggle::set_enabled`. The change reaches PHP the next time it
/// starts; the outcome says whether a running one needs a restart.
#[tauri::command]
pub async fn set_bundled_php_extension(
    php_version: String,
    id: String,
    enabled: bool,
    app: AppHandle,
) -> Result<ToggleOutcome, AppError> {
    let ctx = Ctx::from_app(&app)?;
    tokio::task::spawn_blocking(move || {
        php_ext_toggle::set_enabled(&ctx, &php_version, &id, enabled, Actor::Ui)
    })
    .await
    .map_err(joined)?
}

/// Reads a project's requirements back against the active PHP and
/// Rezure's services — see `doctor::check_project`. Spawns `php -m`, so off
/// the async runtime.
#[tauri::command]
pub async fn diagnose_project(id: String, app: AppHandle) -> Result<ProjectDiagnosis, AppError> {
    let ctx = Ctx::from_app(&app)?;
    tokio::task::spawn_blocking(move || doctor::check_project(&ctx, &id))
        .await
        .map_err(joined)?
}

/// Whether the active PHP can verify an HTTPS certificate — the
/// requirements check's second half, kept separate because it waits on the
/// network. See `services::doctor::TlsCheck`.
#[tauri::command]
pub async fn check_php_tls() -> Result<TlsCheck, AppError> {
    tokio::task::spawn_blocking(doctor::check_active_tls)
        .await
        .map_err(joined)?
}

/// The CA bundle PHP verifies HTTPS against, for the Switch page.
#[tauri::command]
pub fn ca_bundle_status() -> Result<CaBundleStatus, AppError> {
    ca_bundle::status()
}

/// Replaces the CA bundle with curl.se's current one (checksum-verified)
/// and points every installed version's terminal ini at it.
#[tauri::command]
pub async fn update_ca_bundle() -> Result<CaBundleStatus, AppError> {
    ca_bundle::update().await
}

/// The folder a user's own PHP settings go in, shown on the Switch page.
///
/// Read without creating anything: this is a label on a page that loads on
/// its own, and the folder is created by the first PHP process anyway.
#[tauri::command]
pub fn php_config_dir() -> Result<String, AppError> {
    Ok(php_ini::conf_d()?.display().to_string())
}

/// Creates the settings folder if needed and opens it in Explorer.
#[tauri::command]
pub fn open_php_config_dir() -> Result<(), AppError> {
    php::open_config_dir()
}

/// Whether Rezure's PHP is on the user's PATH, where the link points, and
/// which other PHP installs enabling it would override.
#[tauri::command]
pub async fn php_path_status() -> Result<PhpPathStatus, AppError> {
    tokio::task::spawn_blocking(php_path::status)
        .await
        .map_err(joined)?
}

/// Puts Rezure's PHP first on the user's PATH.
///
/// The one action in Rezure that changes something outside the app. Besides
/// this toggle, startup runs it once on its own (see `lib.rs`).
#[tauri::command]
pub async fn enable_php_path(app: AppHandle) -> Result<PhpPathStatus, AppError> {
    let ctx = Ctx::from_app(&app)?;
    tokio::task::spawn_blocking(move || php_path::set_enabled(&ctx, true, Actor::Ui))
        .await
        .map_err(joined)?
}

#[tauri::command]
pub async fn disable_php_path(app: AppHandle) -> Result<PhpPathStatus, AppError> {
    let ctx = Ctx::from_app(&app)?;
    tokio::task::spawn_blocking(move || php_path::set_enabled(&ctx, false, Actor::Ui))
        .await
        .map_err(joined)?
}
