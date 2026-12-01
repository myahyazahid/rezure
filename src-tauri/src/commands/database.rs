//! Thin glue between the Databases page and `services::database` /
//! `services::db_clients`.
//!
//! Everything that touches MariaDB is blocking (it shells out to the
//! bundled client and waits), so the longer-running ones hop onto a
//! blocking task rather than stalling the UI thread while a dump runs.

use std::path::PathBuf;

use tauri::AppHandle;

use crate::services::activity::Actor;
use crate::services::ctx::Ctx;
use crate::services::database::{self, DatabaseInfo, ServerInfo};
use crate::services::db_clients::{self, DbClientInfo};
use crate::utils::error::AppError;

fn joined(e: tokio::task::JoinError) -> AppError {
    AppError::DatabaseQueryFailed(format!("background task panicked: {e}"))
}

#[tauri::command]
pub async fn list_databases() -> Result<Vec<DatabaseInfo>, AppError> {
    tokio::task::spawn_blocking(database::list_databases)
        .await
        .map_err(joined)?
}

#[tauri::command]
pub fn database_server_info() -> ServerInfo {
    database::server_info()
}

#[tauri::command]
pub async fn list_collations() -> Result<Vec<String>, AppError> {
    tokio::task::spawn_blocking(database::list_collations)
        .await
        .map_err(joined)?
}

#[tauri::command]
pub async fn create_database(
    name: String,
    collation: String,
    app: AppHandle,
) -> Result<(), AppError> {
    let ctx = Ctx::from_app(&app)?;
    tokio::task::spawn_blocking(move || database::create(&ctx, &name, &collation, Actor::Ui))
        .await
        .map_err(joined)?
}

#[tauri::command]
pub async fn drop_database(name: String, app: AppHandle) -> Result<(), AppError> {
    let ctx = Ctx::from_app(&app)?;
    tokio::task::spawn_blocking(move || database::delete(&ctx, &name, Actor::Ui))
        .await
        .map_err(joined)?
}

/// Dumps a database and returns the path of the `.sql` it wrote, so the UI
/// can tell the user where it landed instead of just claiming success.
///
/// Progress ticks over `database::EXPORT_PROGRESS_EVENT` while this runs;
/// see `database::watch_export`.
#[tauri::command]
pub async fn export_database(app: AppHandle, name: String) -> Result<String, AppError> {
    let ctx = Ctx::from_app(&app)?;
    let dump = tokio::task::spawn_blocking(move || database::export(&ctx, &name, Actor::Ui))
        .await
        .map_err(joined)??;
    Ok(dump.display().to_string())
}

/// Stops a dump that's still running, if `name` has one. Returns whether
/// there was one to stop — racing a dump that just finished on its own is
/// normal, not an error.
#[tauri::command]
pub fn cancel_export(name: String) -> bool {
    database::cancel_export(&name, Actor::Ui)
}

#[tauri::command]
pub async fn import_sql(name: String, file: String, app: AppHandle) -> Result<(), AppError> {
    let ctx = Ctx::from_app(&app)?;
    tokio::task::spawn_blocking(move || {
        database::import(&ctx, &name, &PathBuf::from(file), Actor::Ui)
    })
    .await
    .map_err(joined)?
}

/// Reveals the exports folder in Explorer.
#[tauri::command]
pub fn open_dumps_folder() -> Result<(), AppError> {
    database::open_dumps_dir()
}

/// The SQL clients installed on this machine — what the "Open" menu offers.
#[tauri::command]
pub fn list_db_clients() -> Vec<DbClientInfo> {
    db_clients::detect()
}

#[tauri::command]
pub fn open_in_db_client(client: String, database: String) -> Result<(), AppError> {
    db_clients::open(&client, &database)
}
