//! Thin glue between the Databases page's profile switcher and
//! `services::db_profiles` — see TahapFND-10 in
//! `docs/v3/rezure-app-v3.8-phases-tasks.md`.

use tauri::AppHandle;

use crate::config::profiles::{Profile, ProfileSource};
use crate::services::activity::Actor;
use crate::services::ctx::Ctx;
use crate::services::db_engine::Engine;
use crate::services::db_profiles::{
    self, AddProfile, DetectedDatadir, ProfileStatus, SwitchResult,
};
use crate::utils::error::AppError;

fn joined(e: tokio::task::JoinError) -> AppError {
    AppError::Database(format!("background task panicked: {e}"))
}

#[tauri::command]
pub fn list_db_profiles() -> Vec<ProfileStatus> {
    db_profiles::list()
}

#[tauri::command]
pub fn active_db_profile() -> Option<Profile> {
    db_profiles::active()
}

/// Datadirs belonging to other tools that aren't profiles yet. Read-only —
/// nothing is registered until the user says so.
#[tauri::command]
pub async fn detect_db_profiles() -> Result<Vec<DetectedDatadir>, AppError> {
    tokio::task::spawn_blocking(db_profiles::detect)
        .await
        .map_err(joined)
}

/// The add-profile form, as one payload — the frontend sends it under a
/// single `request` key.
#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddProfileRequest {
    pub name: String,
    pub datadir_path: String,
    pub engine: Option<Engine>,
    pub version: String,
    pub port: u16,
    pub source: Option<ProfileSource>,
    pub binary_dir: Option<String>,
    pub defaults_file: Option<String>,
}

/// Saves a new profile from the form — the datadir and any named build are
/// checked in `db_profiles::add_profile`.
#[tauri::command]
pub fn add_db_profile(
    request: AddProfileRequest,
    app: AppHandle,
) -> Result<Vec<ProfileStatus>, AppError> {
    let request = AddProfile {
        name: request.name,
        datadir_path: request.datadir_path,
        engine: request.engine,
        version: request.version,
        port: request.port,
        source: request.source.unwrap_or(ProfileSource::Custom),
        binary_dir: request.binary_dir,
        defaults_file: request.defaults_file,
    };
    db_profiles::add_profile(&Ctx::from_app(&app)?, request, Actor::Ui)
}

#[tauri::command]
pub fn remove_db_profile(id: String, app: AppHandle) -> Result<Vec<ProfileStatus>, AppError> {
    db_profiles::remove_profile(&Ctx::from_app(&app)?, &id, Actor::Ui)
}

/// Points the one running server at a different datadir, rolling back if
/// it won't start there — see `db_profiles::switch`. Off the async runtime:
/// a clean shutdown of a large datadir can take seconds.
#[tauri::command]
pub async fn switch_db_profile(id: String, app: AppHandle) -> Result<SwitchResult, AppError> {
    let ctx = Ctx::from_app(&app)?;
    tokio::task::spawn_blocking(move || db_profiles::switch(&ctx, &id, Actor::Ui))
        .await
        .map_err(joined)?
}
