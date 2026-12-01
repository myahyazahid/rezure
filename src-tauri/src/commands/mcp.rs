//! Thin glue between Settings → MCP and `services::mcp`.

use tauri::AppHandle;

use crate::services::activity::Actor;
use crate::services::ctx::Ctx;
use crate::services::mcp::{self, Level, McpStatus};
use crate::utils::error::AppError;

/// The MCP access level, for Settings → MCP — see `mcp::McpStatus`.
#[tauri::command]
pub fn mcp_status(app: AppHandle) -> Result<McpStatus, AppError> {
    Ok(mcp::status(&Ctx::from_app(&app)?))
}

/// Sets the MCP access level — see `mcp::set_access`.
#[tauri::command]
pub fn set_mcp_access(level: Level, app: AppHandle) -> Result<McpStatus, AppError> {
    mcp::set_access(&Ctx::from_app(&app)?, level, Actor::Ui)
}
