//! Thin glue between the Switch page and `services::composer` /
//! `services::composer_catalog`.

use tauri::AppHandle;

use crate::services::activity::Actor;
use crate::services::composer::{self, ComposerVersionStatus};
use crate::services::composer_catalog::{self, ComposerRelease};
use crate::services::ctx::Ctx;
use crate::services::scaffold;
use crate::utils::error::AppError;

/// Whether at least one Composer version is installed — the label a project
/// template's requirements check and the Switch page both read.
#[tauri::command]
pub fn composer_installed() -> bool {
    scaffold::composer_installed()
}

/// Downloads the newest catalog version if nothing is installed yet.
/// Pre-existing entry point (predates per-version installs); scaffolding a
/// Laravel project does the same thing lazily on its own, so this exists
/// for a user who wants Composer ready ahead of time.
#[tauri::command]
pub async fn install_composer() -> Result<(), AppError> {
    scaffold::install_composer().await
}

/// The Composer versions currently on disk, and which one is active.
#[tauri::command]
pub fn list_composer_versions() -> Vec<ComposerVersionStatus> {
    composer::list()
}

/// Switches the active Composer version, re-pointing the global
/// `composer` link when it's on — see `composer::switch_active`.
#[tauri::command]
pub async fn set_active_composer_version(
    id: String,
    app: AppHandle,
) -> Result<Vec<ComposerVersionStatus>, AppError> {
    let ctx = Ctx::from_app(&app)?;
    tokio::task::spawn_blocking(move || composer::switch_active(&ctx, &id, Actor::Ui))
        .await
        .map_err(|e| AppError::Io(format!("background task panicked: {e}")))?
}

/// The versions Composer currently publishes as stable. Hits the network on
/// first use, then serves a cached copy until `refresh` is set.
#[tauri::command]
pub async fn list_composer_catalog(refresh: bool) -> Result<Vec<ComposerRelease>, AppError> {
    composer_catalog::list(refresh).await
}

#[tauri::command]
pub async fn install_composer_version(
    app: AppHandle,
    version: String,
) -> Result<Vec<ComposerVersionStatus>, AppError> {
    composer::install_version(&Ctx::from_app(&app)?, &version, Actor::Ui).await
}
