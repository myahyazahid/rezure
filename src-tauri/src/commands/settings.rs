//! Thin glue between the Settings page and `services::settings`.

use tauri::AppHandle;

use crate::config::settings::Settings;
use crate::services::activity::Actor;
use crate::services::ctx::Ctx;
use crate::services::settings::{self, SettingsPatch, StoragePaths};
use crate::utils::error::AppError;

#[tauri::command]
pub fn get_settings(app: AppHandle) -> Result<Settings, AppError> {
    Ok(settings::current(&Ctx::from_app(&app)?))
}

/// Changes only the fields present in `patch` — see `settings::update`.
#[tauri::command]
pub fn update_settings(patch: SettingsPatch, app: AppHandle) -> Result<Settings, AppError> {
    settings::update(&Ctx::from_app(&app)?, patch, Actor::Ui)
}

/// Where Rezure's own state lives on disk — see `settings::StoragePaths`.
#[tauri::command]
pub fn storage_paths() -> Result<StoragePaths, AppError> {
    settings::storage_paths()
}
