//! The Dev servers dialog: each `proxy` project's dev server, its settings,
//! and starting, stopping and installing it. See `services::dev_servers`.
//!
//! No telemetry here, on purpose: a dev server's id and name are the
//! project's, which isn't Rezure's to send anywhere.
//!
//! Each command builds a `Ctx` and makes one call into
//! `services::dev_servers` (TahapFND-11).

use std::collections::HashMap;

use tauri::AppHandle;

use crate::services::activity::Actor;
use crate::services::ctx::Ctx;
use crate::services::dev_servers::{self, DevServerChange, DevServerRow};
use crate::services::ServiceStatus;
use crate::utils::error::AppError;

/// Runs a blocking action off the async runtime.
async fn blocking<T: Send + 'static>(
    action: impl FnOnce() -> Result<T, AppError> + Send + 'static,
) -> Result<T, AppError> {
    tokio::task::spawn_blocking(action)
        .await
        .map_err(|e| AppError::Io(format!("background task panicked: {e}")))?
}

/// Every `proxy` project's dev server, for the dialog.
#[tauri::command]
pub fn list_dev_servers(app: AppHandle) -> Result<Vec<DevServerRow>, AppError> {
    Ok(dev_servers::refresh_and_list(
        &Ctx::from_app(&app)?,
        Actor::Ui,
    ))
}

/// Each dev server's status by project id — cheap enough to poll, unlike
/// [`list_dev_servers`], which rescans the projects.
#[tauri::command]
pub fn dev_server_statuses(app: AppHandle) -> Result<HashMap<String, ServiceStatus>, AppError> {
    Ok(dev_servers::statuses(&Ctx::from_app(&app)?))
}

/// Saves a project's dev server settings, live at once — see
/// `dev_servers::configure`.
#[tauri::command]
pub fn set_dev_server_config(
    id: String,
    change: DevServerChange,
    app: AppHandle,
) -> Result<Vec<DevServerRow>, AppError> {
    dev_servers::configure(&Ctx::from_app(&app)?, &id, change, Actor::Ui)
}

#[tauri::command]
pub async fn start_dev_server(id: String, app: AppHandle) -> Result<Vec<DevServerRow>, AppError> {
    let ctx = Ctx::from_app(&app)?;
    blocking(move || dev_servers::start_server(&ctx, &id, Actor::Ui)).await
}

#[tauri::command]
pub async fn stop_dev_server(id: String, app: AppHandle) -> Result<Vec<DevServerRow>, AppError> {
    let ctx = Ctx::from_app(&app)?;
    blocking(move || dev_servers::stop_server(&ctx, &id, Actor::Ui)).await
}

/// Stops every dev server that's running.
#[tauri::command]
pub async fn stop_all_dev_servers(app: AppHandle) -> Result<Vec<DevServerRow>, AppError> {
    let ctx = Ctx::from_app(&app)?;
    blocking(move || Ok(dev_servers::stop_all_servers(&ctx, Actor::Ui))).await
}

/// Runs the project's package manager `install` — see
/// `dev_servers::install_dependencies`.
#[tauri::command]
pub async fn install_dev_dependencies(
    id: String,
    app: AppHandle,
) -> Result<Vec<DevServerRow>, AppError> {
    let ctx = Ctx::from_app(&app)?;
    blocking(move || dev_servers::install_dependencies(&ctx, &id, Actor::Ui)).await
}

/// Stops the dev server running for this project outside Rezure (one
/// started from a terminal), so Rezure's own can start in its place.
#[tauri::command]
pub async fn stop_outside_dev_server(
    id: String,
    app: AppHandle,
) -> Result<Vec<DevServerRow>, AppError> {
    let ctx = Ctx::from_app(&app)?;
    blocking(move || dev_servers::stop_outside_server(&ctx, &id, Actor::Ui)).await
}
