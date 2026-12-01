//! Thin glue between Settings → MCP and `services::mcp`.

use tauri::AppHandle;

use crate::db::mcp_calls::McpCall;
use crate::services::activity::Actor;
use crate::services::ctx::Ctx;
use crate::services::mcp::{self, approval, ConfigSnippet, Level, McpStatus};
use crate::utils::error::AppError;

/// The access level, the AI apps connected now and the bridge, for
/// Settings → MCP — see `mcp::McpStatus`.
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

/// The newest MCP calls, newest first (default 200, at most 1,000) — see
/// `mcp::history`.
#[tauri::command]
pub fn list_mcp_calls(limit: Option<i64>, app: AppHandle) -> Result<Vec<McpCall>, AppError> {
    mcp::history(&Ctx::from_app(&app)?, limit.unwrap_or(200))
}

/// Forgets the MCP call history — see `mcp::clear_history`.
#[tauri::command]
pub fn clear_mcp_calls(app: AppHandle) -> Result<(), AppError> {
    mcp::clear_history(&Ctx::from_app(&app)?, Actor::Ui)
}

/// The config to paste into each AI app, with this machine's bridge path —
/// see `mcp::config_snippets`. Rezure writes none of it anywhere.
#[tauri::command]
pub fn mcp_config_snippets() -> Result<Vec<ConfigSnippet>, AppError> {
    mcp::snippets()
}
