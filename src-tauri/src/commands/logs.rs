//! The Logs page: what the services said before the page was listening —
//! see `services::logs` (TahapFND-12 in
//! `docs/v3/rezure-app-v3.8-phases-tasks.md`).

use tauri::AppHandle;

use crate::services::ctx::Ctx;
use crate::services::logs::{self, LogLine};
use crate::utils::error::AppError;

/// The last `lines` lines (default and at most 1,000) of the log `source`
/// names (a service's id or name, or a log file such as
/// `nginx/error.log`), or of every service's output together when there's
/// no `source`. Oldest first; new lines follow as `service://log` events.
#[tauri::command]
pub fn log_backlog(
    source: Option<String>,
    lines: Option<usize>,
    app: AppHandle,
) -> Result<Vec<LogLine>, AppError> {
    logs::backlog(
        &Ctx::from_app(&app)?,
        source.as_deref(),
        lines.unwrap_or(logs::CAPACITY),
    )
}
