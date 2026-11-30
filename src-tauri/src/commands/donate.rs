//! Thin glue between the Donate page and `services::donate`.

use crate::services::donate::{self, DonatePage};
use crate::utils::error::AppError;

#[tauri::command]
pub async fn fetch_donate_config() -> DonatePage {
    donate::fetch().await
}

/// Opens a donation link in the system's default browser. Restricted to
/// `http`/`https` — these URLs come from `rezure-dashboard`, not free-typed
/// user input, but the app should still never hand `tauri_plugin_opener` a
/// `file://` or custom-scheme URL just because a server response said to.
#[tauri::command]
pub fn open_external_link(url: String) -> Result<(), AppError> {
    crate::services::launcher::open_link(&url)
}
