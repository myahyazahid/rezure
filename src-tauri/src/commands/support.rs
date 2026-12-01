//! Thin glue between the Support page and `services::support`.

use tauri::{AppHandle, State};

use crate::config::device::DeviceIdState;
use crate::services::activity::Actor;
use crate::services::ctx::Ctx;
use crate::services::support::{self, AttachmentInfo, SubmitTicketPayload, TicketHistoryItem};
use crate::utils::error::AppError;

#[tauri::command]
pub fn inspect_attachment(path: String) -> Result<AttachmentInfo, AppError> {
    support::inspect_attachment(&path)
}

/// Sends a support ticket from this device — see `support::submit`. The
/// device id and app version come from Rezure, not from the form.
#[tauri::command]
pub async fn submit_ticket(
    payload: SubmitTicketPayload,
    app: AppHandle,
    device: State<'_, DeviceIdState>,
) -> Result<(), AppError> {
    support::submit(
        &Ctx::from_app(&app)?,
        payload,
        &device.0,
        &app.package_info().version.to_string(),
        Actor::Ui,
    )
    .await
}

#[tauri::command]
pub async fn fetch_ticket_history(
    device: State<'_, DeviceIdState>,
) -> Result<Vec<TicketHistoryItem>, AppError> {
    support::fetch_ticket_history(&device.0).await
}
