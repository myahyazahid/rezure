//! The Services page: listing, starting and stopping services, Manage
//! services, ports, and SQL Server LocalDB's instance. Each command builds
//! a `Ctx` and makes one call into `services/` — see TahapFND-07 in
//! `docs/v3/rezure-app-v3.8-phases-tasks.md`.

use tauri::{AppHandle, Manager};

use crate::config::settings::Settings;
use crate::services::activity::Actor;
use crate::services::ctx::Ctx;
use crate::services::lifecycle::{self, ListedService};
use crate::services::localdb_health::{self, LocalDbHealth};
use crate::services::ports::{self, PortHolder};
use crate::services::service_visibility::{self, ManagedService};
use crate::services::start_on_launch;
use crate::services::{mssql_localdb, ServiceInfo, ServiceManager};
use crate::utils::error::AppError;

/// The Services page's rows — every service not removed with Manage
/// services, each with whoever is busy with it.
#[tauri::command]
pub fn list_services(app: AppHandle) -> Result<Vec<ListedService>, AppError> {
    Ok(lifecycle::list_visible(&Ctx::from_app(&app)?))
}

/// The Manage services list: every service, and whether it's on the page.
#[tauri::command]
pub fn list_managed_services(app: AppHandle) -> Result<Vec<ManagedService>, AppError> {
    Ok(service_visibility::managed(&Ctx::from_app(&app)?))
}

/// Adds a service to the Services page or removes it, returning the updated
/// Manage services list. Removing a running service stops it, which for a
/// database can take a while — hence off the async runtime.
#[tauri::command]
pub async fn set_service_shown(
    id: String,
    shown: bool,
    app: AppHandle,
) -> Result<Vec<ManagedService>, AppError> {
    let ctx = Ctx::from_app(&app)?;
    blocking("manage services", move || {
        service_visibility::set_shown(&ctx, &id, shown, Actor::Ui)
    })
    .await
}

/// Marks a service to start, or not, as soon as Rezure opens, returning the
/// settings as they now stand — see `services::start_on_launch`.
#[tauri::command]
pub fn set_service_starts_on_launch(
    id: String,
    on: bool,
    app: AppHandle,
) -> Result<Settings, AppError> {
    start_on_launch::set(&Ctx::from_app(&app)?, &id, on, Actor::Ui)
}

// Spawning/killing a real process (and, for MariaDB's first run, waiting on
// `mariadb-install-db`) can briefly block — these are `async` and hand the
// actual work to `spawn_blocking` so they never tie up the async runtime.

/// Runs a blocking action off the async runtime. A panicked task comes back
/// as the same `AppError` a failed action would, naming `what` was running.
async fn blocking<T: Send + 'static>(
    what: &str,
    action: impl FnOnce() -> Result<T, AppError> + Send + 'static,
) -> Result<T, AppError> {
    tokio::task::spawn_blocking(action)
        .await
        .map_err(|e| AppError::ProcessSpawnFailed {
            name: what.to_string(),
            reason: format!("background task panicked: {e}"),
        })?
}

#[tauri::command]
pub async fn start_service(id: String, app: AppHandle) -> Result<ServiceInfo, AppError> {
    let ctx = Ctx::from_app(&app)?;
    let label = id.clone();
    blocking(&label, move || lifecycle::start(&ctx, &id, Actor::Ui)).await
}

#[tauri::command]
pub async fn stop_service(id: String, app: AppHandle) -> Result<ServiceInfo, AppError> {
    let ctx = Ctx::from_app(&app)?;
    let label = id.clone();
    blocking(&label, move || lifecycle::stop(&ctx, &id, Actor::Ui)).await
}

/// Stops every running service, the same way quitting Rezure does — called
/// by the frontend between downloading an update and installing it.
///
/// Needed because on Windows the updater plugin ends the app with
/// `std::process::exit` once the installer has launched, which skips
/// `RunEvent::ExitRequested` (where a normal quit runs `stop_all`). Without
/// this, nginx, php-cgi and the database outlive the old Rezure and are
/// still holding their ports when the new one starts.
#[tauri::command]
pub async fn stop_services_for_update(app: AppHandle) -> Result<(), AppError> {
    blocking("services", move || {
        app.state::<ServiceManager>().stop_all();
        Ok(())
    })
    .await
}

/// Kills the service outright, skipping the clean shutdown `stop_service`
/// attempts.
///
/// Exists because that shutdown has a timeout, and a server that has hung
/// makes the user wait it out with no way to intervene. The frontend
/// confirms first for anything with state to lose — see `ServiceRow.vue`.
#[tauri::command]
pub async fn force_stop_service(id: String, app: AppHandle) -> Result<ServiceInfo, AppError> {
    let ctx = Ctx::from_app(&app)?;
    let label = id.clone();
    blocking(&label, move || lifecycle::force_stop(&ctx, &id, Actor::Ui)).await
}

/// Who is holding the port a service wants, so a "port in use" failure can
/// name the culprit instead of leaving the user to find it with `netstat`.
///
/// Returns `None` when the port is free — worth checking, since the holder
/// may well have exited between the failed start and the user reading it.
#[tauri::command]
pub async fn port_holder(port: u16) -> Option<PortHolder> {
    tokio::task::spawn_blocking(move || ports::holder(port))
        .await
        .unwrap_or(None)
}

/// Stops whatever is holding `port`, then reports what (if anything) still
/// is — see `ports::free`.
///
/// This is the "it says the port is taken, take it back" action. A process
/// is killed; a Windows service is stopped through a UAC prompt, and with
/// `disable_autostart` set to start Manually. It refuses protected system
/// processes — port 80 belonging to `System` means IIS or the Windows HTTP
/// service, which can't be traced to one service from the port alone.
/// Starting the service afterwards stays a separate, explicit step: freeing
/// a port and claiming it are different decisions, and bundling them would
/// hide a failure of one behind the other.
#[tauri::command]
pub async fn free_port(
    port: u16,
    disable_autostart: Option<bool>,
    app: AppHandle,
) -> Result<Option<PortHolder>, AppError> {
    let ctx = Ctx::from_app(&app)?;
    blocking("free port", move || {
        ports::free(&ctx, port, disable_autostart.unwrap_or(false), Actor::Ui)
    })
    .await
}

/// Opens a running service's web UI (Mailpit's inbox) in the default
/// browser — see `lifecycle::open_web_ui`.
#[tauri::command]
pub fn open_service_ui(id: String, app: AppHandle) -> Result<(), AppError> {
    lifecycle::open_web_ui(&Ctx::from_app(&app)?, &id)
}

#[tauri::command]
pub async fn restart_service(id: String, app: AppHandle) -> Result<ServiceInfo, AppError> {
    let ctx = Ctx::from_app(&app)?;
    let label = id.clone();
    blocking(&label, move || lifecycle::restart(&ctx, &id, Actor::Ui)).await
}

/// The disk check for SQL Server LocalDB — whether the disk under it has a
/// sector size SQL Server can run on, and whether the fix is in place. See
/// `services::localdb_health`.
#[tauri::command]
pub async fn localdb_health() -> Result<LocalDbHealth, AppError> {
    tokio::task::spawn_blocking(localdb_health::check)
        .await
        .map_err(|e| AppError::Io(format!("background task panicked: {e}")))
}

/// Applies Microsoft's NVMe sector size workaround through one UAC prompt
/// and returns the disk check as it now stands — see
/// `localdb_health::fix_disk`. Windows has to restart before it takes
/// effect; the frontend only calls this from a button the user pressed.
#[tauri::command]
pub async fn fix_localdb_disk(app: AppHandle) -> Result<LocalDbHealth, AppError> {
    let ctx = Ctx::from_app(&app)?;
    blocking(mssql_localdb::SERVICE_ID, move || {
        localdb_health::fix_disk(&ctx, Actor::Ui)
    })
    .await
}

/// Deletes Rezure's LocalDB instance, creates it afresh and starts it — see
/// `mssql_localdb::recreate_instance`. Detaches whatever databases the old
/// one had; the frontend says so before calling this.
#[tauri::command]
pub async fn recreate_localdb_instance(app: AppHandle) -> Result<ServiceInfo, AppError> {
    let ctx = Ctx::from_app(&app)?;
    blocking(mssql_localdb::SERVICE_ID, move || {
        mssql_localdb::recreate_instance(&ctx, Actor::Ui)
    })
    .await
}

/// Moves Rezure's LocalDB instance to another installed release — `id` is
/// the release's package id from `services::msi` — see
/// `mssql_localdb::switch_release`. The frontend says first that this
/// detaches the old instance's databases.
#[tauri::command]
pub async fn switch_localdb_release(id: String, app: AppHandle) -> Result<ServiceInfo, AppError> {
    let ctx = Ctx::from_app(&app)?;
    blocking(mssql_localdb::SERVICE_ID, move || {
        mssql_localdb::switch_release(&ctx, &id, Actor::Ui)
    })
    .await
}
