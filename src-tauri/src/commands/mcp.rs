//! Thin glue between Settings → MCP and `services::mcp`.

use tauri::AppHandle;

use crate::services::activity::Actor;
use crate::services::ctx::Ctx;
use crate::services::mcp::{self, approval, Level, McpStatus};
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

/// The approvals waiting on Rezure's dialog, for a window that opened (or
/// reloaded) after they were asked — see `services::mcp::approval`.
#[tauri::command]
pub fn pending_mcp_approvals(app: AppHandle) -> Result<Vec<approval::Request>, AppError> {
    Ok(Ctx::from_app(&app)?.mcp.approvals.pending())
}

/// The user's answer to an approval an AI app asked for — see
/// `approval::respond`.
#[tauri::command]
pub fn respond_mcp_approval(id: String, allow: bool, app: AppHandle) -> Result<(), AppError> {
    approval::respond(&Ctx::from_app(&app)?, &id, allow, Actor::Ui)
}
