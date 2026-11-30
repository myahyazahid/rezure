//! The Projects page. Each command builds a `Ctx` and makes one call into
//! `services::projects` — see TahapFND-08 in
//! `docs/v3/rezure-app-v3.8-phases-tasks.md`.

use tauri::AppHandle;

use crate::db::projects::ProjectInfo;
use crate::services::activity::Actor;
use crate::services::ctx::Ctx;
use crate::services::frameworks::FrameworkCatalog;
use crate::services::scaffold::{self, ProjectTemplate};
use crate::services::{hosts, projects};
use crate::utils::error::AppError;

/// Runs a blocking action off the async runtime.
async fn blocking<T: Send + 'static>(
    action: impl FnOnce() -> Result<T, AppError> + Send + 'static,
) -> Result<T, AppError> {
    tokio::task::spawn_blocking(action)
        .await
        .map_err(|e| AppError::Io(format!("background task panicked: {e}")))?
}

/// Every project, after bringing the vhosts up to date with what's on disk
/// — see `projects::refresh_and_list`.
#[tauri::command]
pub fn list_projects(app: AppHandle) -> Result<Vec<ProjectInfo>, AppError> {
    projects::refresh_and_list(&Ctx::from_app(&app)?, Actor::Ui)
}

/// Pins (or, with `version: null`, clears back to the global default) the
/// PHP version this one project is served by — see
/// `projects::set_php_version`.
#[tauri::command]
pub fn set_project_php_version(
    id: String,
    version: Option<String>,
    app: AppHandle,
) -> Result<(), AppError> {
    projects::set_php_version(&Ctx::from_app(&app)?, &id, version.as_deref(), Actor::Ui)
}

/// Pins (or clears) the Node.js version this one project's terminal and dev
/// server resolve — see `projects::set_node_version`.
#[tauri::command]
pub fn set_project_node_version(
    id: String,
    version: Option<String>,
    app: AppHandle,
) -> Result<(), AppError> {
    projects::set_node_version(&Ctx::from_app(&app)?, &id, version.as_deref(), Actor::Ui)
}

/// Writes every detected project's domain into the OS hosts file, prompting
/// the user for admin rights via a real Windows UAC dialog — see
/// `hosts::sync`. Never called automatically — only from an explicit action
/// the user takes, since it's a system file and the elevation prompt
/// shouldn't show up as a surprise side effect of just opening the Projects
/// page.
///
/// Returns `true` if the hosts file changed, `false` if it was already up
/// to date (no elevation prompt is shown in that case at all).
#[tauri::command]
pub async fn sync_hosts(app: AppHandle) -> Result<bool, AppError> {
    let ctx = Ctx::from_app(&app)?;
    blocking(move || hosts::sync(&ctx, Actor::Ui)).await
}

#[tauri::command]
pub fn list_project_templates() -> Vec<ProjectTemplate> {
    scaffold::TEMPLATES.to_vec()
}

/// The folder new projects are created under — shown in the "New project"
/// dialog so the path preview matches reality.
#[tauri::command]
pub fn www_root() -> Result<String, AppError> {
    projects::www_root().map(|p| p.display().to_string())
}

/// Creates a new project under `www_root()` from a template — see
/// `projects::create`. Can take a while; the frontend shows a pending state
/// for the duration.
#[tauri::command]
pub async fn create_project(
    name: String,
    template: String,
    app: AppHandle,
) -> Result<(), AppError> {
    projects::create(&Ctx::from_app(&app)?, &name, &template, Actor::Ui).await
}

/// Opens the project's site in the default browser, starting its dev server
/// first where that's on — see `projects::open_site`.
#[tauri::command]
pub async fn open_project_site(id: String, app: AppHandle) -> Result<(), AppError> {
    let ctx = Ctx::from_app(&app)?;
    blocking(move || projects::open_site(&ctx, &id, Actor::Ui)).await
}

/// Opens the project folder in Explorer.
#[tauri::command]
pub fn open_project_folder(id: String, app: AppHandle) -> Result<(), AppError> {
    projects::open_folder(&Ctx::from_app(&app)?, &id)
}

/// Opens a terminal in the project folder, with this project's effective PHP
/// and Node.js versions first on its `PATH` — see `projects::open_terminal`.
#[tauri::command]
pub fn open_project_terminal(id: String, app: AppHandle) -> Result<(), AppError> {
    projects::open_terminal(&Ctx::from_app(&app)?, &id)
}

/// Opens the project folder in the code editor chosen in Settings — see
/// `projects::open_editor`.
#[tauri::command]
pub fn open_project_editor(id: String, app: AppHandle) -> Result<(), AppError> {
    projects::open_editor(&Ctx::from_app(&app)?, &id)
}

/// What linking a folder would produce — name, framework, docroot and the
/// domain it would get — without registering anything. Also where a bad
/// path is refused, so the dialog can say why before the user commits.
#[tauri::command]
pub fn preview_project_link(
    path: String,
    framework: Option<String>,
    docroot: Option<String>,
) -> Result<projects::LinkPreview, AppError> {
    projects::preview_link(&path, framework, docroot)
}

/// Registers a folder outside `www` as a project — see `projects::link`.
#[tauri::command]
pub fn link_project(
    path: String,
    name: Option<String>,
    domain: Option<String>,
    framework: Option<String>,
    docroot: Option<String>,
    app: AppHandle,
) -> Result<(), AppError> {
    projects::link(
        &Ctx::from_app(&app)?,
        &path,
        name,
        domain,
        framework,
        docroot,
        Actor::Ui,
    )
}

/// Forgets a linked project. The folder and everything in it is left
/// exactly as it was — this only removes Rezure's pointer to it.
#[tauri::command]
pub fn unlink_project(id: String, app: AppHandle) -> Result<(), AppError> {
    projects::unlink(&Ctx::from_app(&app)?, &id, Actor::Ui)
}

/// Deletes a project from `www`, stopping its dev server first — see
/// `projects::delete`. Linked projects are refused.
#[tauri::command]
pub async fn delete_project(id: String, app: AppHandle) -> Result<(), AppError> {
    let ctx = Ctx::from_app(&app)?;
    blocking(move || projects::delete(&ctx, &id, Actor::Ui)).await
}

/// Every framework the pickers can offer, plus anything wrong with the
/// definitions or with a project's saved choice.
#[tauri::command]
pub fn list_frameworks() -> Result<FrameworkCatalog, AppError> {
    projects::framework_catalog()
}

/// Re-reads the user's own `etc\frameworks.json` and re-serves every
/// project — see `projects::reload_frameworks`.
#[tauri::command]
pub fn reload_frameworks(app: AppHandle) -> Result<FrameworkCatalog, AppError> {
    projects::reload_frameworks(&Ctx::from_app(&app)?, Actor::Ui)
}

/// Serves a project as `framework` (an id) or from `docroot` (a subfolder,
/// "Custom") — or, with neither, goes back to what detection says. See
/// `projects::set_framework`.
#[tauri::command]
pub fn set_project_framework(
    id: String,
    framework: Option<String>,
    docroot: Option<String>,
    app: AppHandle,
) -> Result<(), AppError> {
    projects::set_framework(&Ctx::from_app(&app)?, &id, framework, docroot, Actor::Ui)
}
