//! Thin glue for long operations the UI follows by their progress events:
//! an install's Cancel button. See `services::progress::Operations`.

use tauri::AppHandle;

use crate::services::activity::Actor;
use crate::services::ctx::Ctx;
use crate::utils::error::AppError;

/// Asks the running operation `operation_id` (from its progress events) to
/// stop. `false` when it isn't running any more — it may just have finished.
#[tauri::command]
pub fn cancel_operation(operation_id: String, app: AppHandle) -> Result<bool, AppError> {
    Ok(Ctx::from_app(&app)?
        .operations
        .cancel(&operation_id, Actor::Ui))
}
