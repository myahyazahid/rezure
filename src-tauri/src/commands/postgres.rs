//! Thin glue between the Switch page and `services::postgres` /
//! `services::postgres_catalog`, and between the Databases page's Users
//! dialog and `services::postgres_roles`.

use tauri::AppHandle;

use crate::services::activity::Actor;
use crate::services::ctx::Ctx;
use crate::services::postgres::{self, PostgresVersionStatus};
use crate::services::postgres_catalog::{self, PostgresRelease};
use crate::services::postgres_roles::{self, ConnectionSnippet, NewRole, PostgresRole};
use crate::utils::error::AppError;

/// The PostgreSQL versions currently on disk, and which one is active.
#[tauri::command]
pub fn list_postgres_versions() -> Vec<PostgresVersionStatus> {
    postgres::list()
}

/// Switches the active PostgreSQL version, moving a running server onto
/// it — see `postgres::switch_active`. Off the async runtime, since
/// stopping a database can take a while.
#[tauri::command]
pub async fn set_active_postgres_version(
    id: String,
    app: AppHandle,
) -> Result<Vec<PostgresVersionStatus>, AppError> {
    let ctx = Ctx::from_app(&app)?;
    tokio::task::spawn_blocking(move || postgres::switch_active(&ctx, &id, Actor::Ui))
        .await
        .map_err(|e| AppError::ProcessSpawnFailed {
            name: postgres::SERVICE_NAME.to_string(),
            reason: format!("background task panicked: {e}"),
        })?
}

/// The versions Rezure can install — a pinned list, so no network involved.
#[tauri::command]
pub fn list_postgres_catalog() -> Vec<PostgresRelease> {
    postgres_catalog::list()
}

#[tauri::command]
pub async fn install_postgres_version(app: AppHandle, version: String) -> Result<(), AppError> {
    postgres_catalog::install_version(&Ctx::from_app(&app)?, &version, Actor::Ui).await
}

fn joined(e: tokio::task::JoinError) -> AppError {
    AppError::DatabaseQueryFailed(format!("background task panicked: {e}"))
}

/// The users on Rezure's own PostgreSQL — see `services::postgres_roles`.
#[tauri::command]
pub async fn list_postgres_roles() -> Result<Vec<PostgresRole>, AppError> {
    tokio::task::spawn_blocking(postgres_roles::list)
        .await
        .map_err(joined)?
}

/// Creates a user (and optionally a database it owns), returning the list
/// as it now stands.
#[tauri::command]
pub async fn create_postgres_role(
    role: NewRole,
    app: AppHandle,
) -> Result<Vec<PostgresRole>, AppError> {
    let ctx = Ctx::from_app(&app)?;
    tokio::task::spawn_blocking(move || postgres_roles::create_role(&ctx, &role, Actor::Ui))
        .await
        .map_err(joined)?
}

#[tauri::command]
pub async fn set_postgres_role_password(
    name: String,
    password: Option<String>,
    app: AppHandle,
) -> Result<(), AppError> {
    let ctx = Ctx::from_app(&app)?;
    tokio::task::spawn_blocking(move || {
        postgres_roles::set_role_password(&ctx, &name, password.as_deref(), Actor::Ui)
    })
    .await
    .map_err(joined)?
}

#[tauri::command]
pub async fn drop_postgres_role(
    name: String,
    app: AppHandle,
) -> Result<Vec<PostgresRole>, AppError> {
    let ctx = Ctx::from_app(&app)?;
    tokio::task::spawn_blocking(move || postgres_roles::drop_role(&ctx, &name, Actor::Ui))
        .await
        .map_err(joined)?
}

/// The settings that point an app at `user` — `password` being the one the
/// user just typed, since Rezure doesn't keep it.
#[tauri::command]
pub fn postgres_connection_snippets(
    user: String,
    password: Option<String>,
    database: Option<String>,
) -> Vec<ConnectionSnippet> {
    postgres_roles::snippets(&user, password.as_deref(), database.as_deref())
}
