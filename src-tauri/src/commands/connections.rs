//! Thin glue between the Databases page's connection switcher and
//! `services::connections` — see TahapFND-10 in
//! `docs/v3/rezure-app-v3.8-phases-tasks.md`.
//!
//! Anything that reaches a remote host blocks for as long as the network
//! takes — up to `CONNECT_TIMEOUT_SECS` for a host that never answers — so
//! those commands hop onto a blocking task rather than freezing the UI
//! thread on a server that may not exist.

use tauri::AppHandle;

use crate::services::activity::Actor;
use crate::services::connections::{self, ConnectionRequest, ConnectionStatus, TargetResult};
use crate::services::ctx::Ctx;
use crate::services::mssql_discovery::{self, DetectedSqlServer};
use crate::utils::error::AppError;

fn joined(e: tokio::task::JoinError) -> AppError {
    AppError::Database(format!("background task panicked: {e}"))
}

#[tauri::command]
pub fn list_db_connections() -> Vec<ConnectionStatus> {
    connections::list()
}

/// Connects to a server that isn't saved yet and reports its version — see
/// `connections::test`.
#[tauri::command]
pub async fn test_db_connection(request: ConnectionRequest) -> Result<String, AppError> {
    tokio::task::spawn_blocking(move || connections::test(&request))
        .await
        .map_err(joined)?
}

/// SQL Server instances already installed on this machine, for the Add
/// connection form to offer. Read-only; nothing is saved until the user picks
/// one, tests it and saves.
///
/// On a blocking task: it runs `reg`, `sc` and `SqlLocalDB`, which are
/// quick but are still processes.
#[tauri::command]
pub async fn detect_sqlserver_instances() -> Result<Vec<DetectedSqlServer>, AppError> {
    tokio::task::spawn_blocking(mssql_discovery::detect)
        .await
        .map_err(joined)
}

/// Saves a connection — see `connections::add_connection`. Writes to the
/// server are refused by default.
#[tauri::command]
pub fn add_db_connection(
    request: ConnectionRequest,
    app: AppHandle,
) -> Result<Vec<ConnectionStatus>, AppError> {
    connections::add_connection(&Ctx::from_app(&app)?, request, Actor::Ui)
}

#[tauri::command]
pub fn remove_db_connection(id: String, app: AppHandle) -> Result<Vec<ConnectionStatus>, AppError> {
    connections::remove_connection(&Ctx::from_app(&app)?, &id, Actor::Ui)
}

/// Supplies (or corrects) the password for a saved connection — the
/// "unlock" path for one whose password was never persisted.
#[tauri::command]
pub fn set_db_connection_password(
    id: String,
    password: String,
    save: bool,
    app: AppHandle,
) -> Result<Vec<ConnectionStatus>, AppError> {
    connections::set_connection_password(&Ctx::from_app(&app)?, &id, &password, save, Actor::Ui)
}

/// Points the Databases page at a remote connection — see
/// `connections::use_connection`.
#[tauri::command]
pub fn use_db_connection(id: String, app: AppHandle) -> Result<TargetResult, AppError> {
    connections::use_connection(&Ctx::from_app(&app)?, &id, Actor::Ui)
}

/// Points the Databases page back at the local server.
#[tauri::command]
pub fn use_local_db_profile(app: AppHandle) -> Result<TargetResult, AppError> {
    connections::use_local(&Ctx::from_app(&app)?, Actor::Ui)
}
