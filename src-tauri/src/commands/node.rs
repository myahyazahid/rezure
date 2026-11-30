//! Thin glue between the Switch page and `services::node`/`services::node_catalog`.

use tauri::AppHandle;

use crate::services::activity::Actor;
use crate::services::ctx::Ctx;
use crate::services::node::{self, NodeVersionStatus};
use crate::services::node_catalog::{self, NodeRelease};
use crate::utils::error::AppError;

/// The Node.js versions currently on disk, and which one is active.
#[tauri::command]
pub fn list_node_versions() -> Vec<NodeVersionStatus> {
    node::list()
}

/// Switches the global active Node.js version — see
/// `node::switch_active`. Off the async runtime: re-pointing the PATH link
/// goes through PowerShell.
#[tauri::command]
pub async fn set_active_node_version(
    id: String,
    app: AppHandle,
) -> Result<Vec<NodeVersionStatus>, AppError> {
    let ctx = Ctx::from_app(&app)?;
    tokio::task::spawn_blocking(move || node::switch_active(&ctx, &id, Actor::Ui))
        .await
        .map_err(|e| AppError::Io(format!("background task panicked: {e}")))?
}

/// The versions nodejs.org currently publishes (newest patch per LTS line,
/// plus the newest Current release). Hits the network on first use, then
/// serves a cached copy until `refresh` is set.
#[tauri::command]
pub async fn list_node_catalog(refresh: bool) -> Result<Vec<NodeRelease>, AppError> {
    node_catalog::list(refresh).await
}

/// Also points the global `node` link at the active version when it's on —
/// the first install is what gives it anything to point at.
#[tauri::command]
pub async fn install_node_version(app: AppHandle, version: String) -> Result<(), AppError> {
    node_catalog::install_version(&Ctx::from_app(&app)?, &version, Actor::Ui).await
}
