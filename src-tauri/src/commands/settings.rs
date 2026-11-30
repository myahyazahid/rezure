//! Thin glue between the Settings page and `services::settings`.

use tauri::AppHandle;

use crate::config::settings::Settings;
use crate::services::activity::Actor;
use crate::services::ctx::Ctx;
use crate::services::editors::{self, EditorInfo};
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

/// The code editors a project can be opened in, with which are installed —
/// see `editors::detect`. Reads the disk and each editor's icon, so it's a
/// command of its own rather than part of `get_settings`.
#[tauri::command]
pub fn list_code_editors() -> Result<Vec<EditorInfo>, AppError> {
    Ok(editors::detect())
}

/// Where Rezure's own state lives on disk — see `settings::StoragePaths`.
#[tauri::command]
pub fn storage_paths() -> Result<StoragePaths, AppError> {
    settings::storage_paths()
}
