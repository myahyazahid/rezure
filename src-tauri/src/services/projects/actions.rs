//! The project action functions every caller shares — the Projects page,
//! startup, and in v3.9 the MCP server — re-exported from
//! `services::projects`.
//!
//! Each resolves the project it's given (see [`resolve`](super::resolve)),
//! holds its keys in `ops_lock` (`project:<id>`, and `vhosts` for anything
//! that rewrites them), records what it did with who asked, and reports to
//! telemetry what `docs/telemetry-contract.md` says. Helpers named
//! `*_locked` assume the caller already holds `vhosts`.

use std::collections::HashMap;
use std::time::Duration;

use rusqlite::Connection;

use super::{
    choice, framework_catalog, register_link, remove_link, resolve, resolve_pin, store_framework,
    LinkPreview,
};
use crate::config;
use crate::db::projects::ProjectInfo;
use crate::db::{self};
use crate::services::activity::{Actor, Change, Domain};
use crate::services::ctx::Ctx;
use crate::services::dev_servers::{self, DevSpec};
use crate::services::frameworks::{self, FrameworkCatalog, ServeProfile};
use crate::services::ops_lock::{self, Mode, OpsGuard};
use crate::services::runtime::Runtime;
use crate::services::{
    composer, editors, launcher, lifecycle, project_stack, scaffold, telemetry, ServiceStatus,
};
use crate::utils::error::AppError;
use crate::utils::sync::lock;

/// The key for the vhost files, the PHP pool and dev server reconciling,
/// and nginx's reload — everything [`sync`] touches.
pub const VHOSTS_KEY: &str = "vhosts";

/// How long a project action waits for another to finish. Every one is
/// short (a delete stopping a dev server is the longest), so callers of
/// every kind wait rather than being turned away.
const PROJECT_WAIT: Duration = Duration::from_secs(60);

/// The key for one project: linking, deleting, pinning, its framework.
pub fn project_key(id: &str) -> String {
    format!("project:{id}")
}

fn take(ctx: &Ctx, keys: &[String], actor: &Actor, operation: &str) -> Result<OpsGuard, AppError> {
    ctx.ops
        .acquire(keys, actor.clone(), operation, Mode::Wait(PROJECT_WAIT))
}

/// Records `operation` on `target` with how it went.
fn record<T>(ctx: &Ctx, actor: Actor, operation: &str, target: &str, result: &Result<T, AppError>) {
    lifecycle::record(ctx, actor, Domain::Projects, operation, target, result);
}

// ------------------------------------------------------------------ sync

/// Brings the vhost files up to date with what's on disk and, when that
/// actually changed something, makes a running nginx pick it up. Also
/// reconciles the pooled PHP services (`ServiceManager::sync_php_pool`)
/// against the versions the current projects pin, and the dev servers
/// (`ServiceManager::sync_dev_servers`) against the same scan with each
/// project's Node.js pin, and returns their specs — so a caller about to
/// start one starts it as it is now, not as it was when the app opened.
///
/// Holds `vhosts`. Best-effort throughout — a vhost hiccup leaves a warning
/// in the log, not a failed action — so it returns no error: an empty list
/// when it couldn't run.
///
/// The `changed` check on the reload is what lets this be safe to call on
/// every visit to the Projects page: without it, simply opening the page
/// would cycle nginx's workers. Only a real change is recorded as activity,
/// for the same reason.
pub fn sync(ctx: &Ctx, actor: Actor) -> Vec<DevSpec> {
    match take(ctx, &[VHOSTS_KEY.to_string()], &actor, "sync") {
        Ok(_held) => sync_locked(ctx, &actor),
        Err(err) => {
            log::warn!("vhosts not synced: {err}");
            Vec::new()
        }
    }
}

/// [`sync`], with `vhosts` already held.
fn sync_locked(ctx: &Ctx, actor: &Actor) -> Vec<DevSpec> {
    // The pins have to come from SQLite: a filesystem scan alone can't know
    // them, and without them every pin would silently be a no-op.
    let (php_versions, node_versions) = saved_pins(ctx);

    // `ServiceManager::sync_php_pool` is the port resolver itself, rather
    // than ports being computed here: only it knows which port an
    // already-registered pooled service is really bound to (see
    // `php_pool::assign_ports` for the bug that prevents).
    let pool = |wanted: &std::collections::BTreeSet<String>| ctx.services.sync_php_pool(wanted);
    match ctx.hosting.write_vhosts(&php_versions, &pool) {
        Ok(sync) => {
            if sync.changed {
                reload_nginx_if_running(ctx);
                ctx.record_activity(
                    Change::new(actor.clone(), Domain::Projects, "sync_vhosts", VHOSTS_KEY)
                        .detail(format!("{} active", sync.active)),
                );
            }
            let specs = dev_servers::specs(
                &sync.projects,
                &frameworks::registry(),
                &config::dev_servers::load(),
                &node_versions,
            );
            ctx.services.sync_dev_servers(&specs);
            specs
        }
        Err(err) => {
            log::warn!("failed to sync nginx vhosts: {err}");
            Vec::new()
        }
    }
}

type Pins = HashMap<String, Option<String>>;

/// Every project's PHP and Node.js pins, best-effort: without the database
/// every project is served on the global versions.
fn saved_pins(ctx: &Ctx) -> (Pins, Pins) {
    let db = match ctx.db() {
        Ok(db) => db,
        Err(err) => {
            log::warn!("project pins unavailable: {err}");
            return Default::default();
        }
    };
    let conn = lock(&db.0);
    let php = db::projects::fetch_php_versions(&conn).unwrap_or_else(|err| {
        log::warn!("failed to load PHP version overrides: {err}");
        Default::default()
    });
    let node = db::projects::fetch_node_versions(&conn).unwrap_or_else(|err| {
        log::warn!("failed to load Node.js version overrides: {err}");
        Default::default()
    });
    (php, node)
}

/// Makes a vhost change live without waiting for nginx's next restart.
/// Skipped when nginx isn't running — there's nothing to reload, and the
/// files on disk are already right for whenever it starts.
fn reload_nginx_if_running(ctx: &Ctx) {
    let Ok(nginx) = ctx.services.find("nginx") else {
        return;
    };
    if nginx.info().status != ServiceStatus::Running {
        return;
    }
    if let Err(err) = ctx.hosting.reload_nginx() {
        log::warn!("failed to reload nginx after a project change: {err}");
    }
}

// ------------------------------------------------------------------ listing

/// Every project, with its open history and PHP/Node pins from SQLite and
/// its stack annotated against what's installed. Reads only: no vhost
/// sync, no nginx reload, nothing written — see [`refresh_and_list`] for
/// the Projects page's version.
pub fn list(ctx: &Ctx) -> Result<Vec<ProjectInfo>, AppError> {
    let mut projects = ctx.hosting.scan()?;
    match ctx.db() {
        Ok(db) => merge_saved_state(&lock(&db.0), &mut projects),
        Err(err) => log::warn!("project history unavailable: {err}"),
    }
    // After the pins: what serves a project depends on them.
    project_stack::annotate(
        &mut projects,
        &project_stack::Installed::gather(ctx.services.list()),
    );
    Ok(projects)
}

/// [`sync`], then [`list`], then each listed project recorded as seen —
/// what the Projects page asks for. A folder dropped into `www` by hand
/// shows up in a scan and nowhere else, so this is where its vhost gets
/// written and nginx reloaded for it.
pub fn refresh_and_list(ctx: &Ctx, actor: Actor) -> Result<Vec<ProjectInfo>, AppError> {
    sync(ctx, actor);
    let projects = list(ctx)?;
    record_seen(ctx, &projects);
    Ok(projects)
}

/// What [`list`] adds to a bare scan from SQLite: each project's open
/// history and its PHP/Node pins. Reads only.
///
/// Best-effort, same reasoning as the vhost sync: a SQLite hiccup
/// shouldn't stop the list from loading, just leave it without history for
/// this call.
pub(crate) fn merge_saved_state(conn: &Connection, detected: &mut [ProjectInfo]) {
    match db::projects::fetch_history(conn) {
        Ok(history) => {
            for project in detected.iter_mut() {
                if let Some((last_opened_at, open_count)) = history.get(&project.id) {
                    project.last_opened_at = *last_opened_at;
                    project.open_count = *open_count;
                }
            }
        }
        Err(err) => log::warn!("failed to load project history: {err}"),
    }
    match db::projects::fetch_php_versions(conn) {
        Ok(versions) => {
            for project in detected.iter_mut() {
                if let Some(version) = versions.get(&project.id) {
                    project.php_version = version.clone();
                }
            }
        }
        Err(err) => log::warn!("failed to load project PHP version overrides: {err}"),
    }
    match db::projects::fetch_node_versions(conn) {
        Ok(versions) => {
            for project in detected.iter_mut() {
                if let Some(version) = versions.get(&project.id) {
                    project.node_version = version.clone();
                }
            }
        }
        Err(err) => log::warn!("failed to load project Node.js version overrides: {err}"),
    }
}

/// Records each project as seen (name, path, domain, stack) in SQLite.
/// Best-effort.
fn record_seen(ctx: &Ctx, projects: &[ProjectInfo]) {
    let Ok(db) = ctx.db() else {
        return;
    };
    let conn = lock(&db.0);
    for project in projects {
        if let Err(err) = db::projects::upsert_seen(&conn, project) {
            log::warn!(
                "failed to record {} in the project database: {err}",
                project.id
            );
        }
    }
}

// ------------------------------------------------------------------ pins

/// Pins (or, with `version: None`, clears back to the global default) the
/// PHP version the project `project` names is served by — see
/// `services::php_pool` for what that makes possible. The project must
/// exist and the version be installed ([`resolve_pin`]); re-syncs the vhosts
/// (and through them the PHP pool) at once, so the change is live.
pub fn set_php_version(
    ctx: &Ctx,
    project: &str,
    version: Option<&str>,
    actor: Actor,
) -> Result<(), AppError> {
    set_pin(ctx, project, Runtime::Php, version, actor)
}

/// Pins (or clears) the Node.js version the project's terminal and dev
/// server resolve, like [`set_php_version`]. The resync is for the dev
/// server alone: its spec carries the version, so a stopped one is rebuilt
/// with the new one at once, and a running one at its next stop.
pub fn set_node_version(
    ctx: &Ctx,
    project: &str,
    version: Option<&str>,
    actor: Actor,
) -> Result<(), AppError> {
    set_pin(ctx, project, Runtime::Node, version, actor)
}

fn set_pin(
    ctx: &Ctx,
    project: &str,
    runtime: Runtime,
    version: Option<&str>,
    actor: Actor,
) -> Result<(), AppError> {
    let (id, version) = resolve_pin(ctx, project, runtime, version)?;
    let operation = match runtime {
        Runtime::Php => "pin_php",
        Runtime::Node => "pin_node",
        other => {
            return Err(AppError::InvalidChoice {
                what: "runtime a project can pin".to_string(),
                value: other.id().to_string(),
                available: vec!["php".to_string(), "node".to_string()],
            })
        }
    };
    let _held = take(
        ctx,
        &[project_key(&id), VHOSTS_KEY.to_string()],
        &actor,
        operation,
    )?;
    {
        let conn = lock(&ctx.db()?.0);
        match runtime {
            Runtime::Php => db::projects::set_php_version(&conn, &id, version.as_deref())?,
            _ => db::projects::set_node_version(&conn, &id, version.as_deref())?,
        }
    }
    sync_locked(ctx, &actor);
    ctx.record_activity(
        Change::new(actor, Domain::Projects, operation, &id)
            .detail(version.unwrap_or_else(|| "cleared".to_string())),
    );
    Ok(())
}

// ------------------------------------------------------------------ link, delete, framework

/// What linking the folder at `path` would produce — name, framework,
/// docroot and the domain it would get — without registering anything.
/// `framework` (an id) or `docroot` (a subfolder, "Custom") previews the
/// user's own choice instead of detection; at most one of them.
pub fn preview_link(
    path: &str,
    framework: Option<String>,
    docroot: Option<String>,
) -> Result<LinkPreview, AppError> {
    let choice = choice(framework, docroot)?;
    super::prepare_link(path, choice.as_ref())
}

/// Registers the folder at `path` as a project ([`register_link`]) and
/// serves it. Nothing inside the folder is read, written or moved.
/// `framework` and `docroot` as in [`preview_link`]. Reported as
/// `project.linked` when the user did it.
#[allow(clippy::too_many_arguments)]
pub fn link(
    ctx: &Ctx,
    path: &str,
    name: Option<String>,
    domain: Option<String>,
    framework: Option<String>,
    docroot: Option<String>,
    actor: Actor,
) -> Result<(), AppError> {
    let choice = choice(framework, docroot)?;
    let held = take(
        ctx,
        &[VHOSTS_KEY.to_string(), "config:links".to_string()],
        &actor,
        "link",
    )?;
    let result = register_link(path, name, domain, choice);
    if result.is_ok() {
        sync_locked(ctx, &actor);
    }
    drop(held);
    record(ctx, actor.clone(), "link", path, &result);
    let outcome = result?;
    if actor == Actor::Ui {
        let (name, payload) =
            telemetry::framework_event(&outcome.detected_framework, outcome.choice.as_ref());
        ctx.record_telemetry("project.linked", Some(&name), payload);
    }
    Ok(())
}

/// Forgets the linked project `project` names. The folder and everything in
/// it is left exactly as it was — only Rezure's pointer to it goes.
pub fn unlink(ctx: &Ctx, project: &str, actor: Actor) -> Result<(), AppError> {
    let project = resolve(ctx, project)?;
    let held = take(
        ctx,
        &[
            project_key(&project.id),
            VHOSTS_KEY.to_string(),
            "config:links".to_string(),
        ],
        &actor,
        "unlink",
    )?;
    let result = remove_link(&project.id);
    if result.is_ok() {
        sync_locked(ctx, &actor);
    }
    drop(held);
    record(ctx, actor, "unlink", &project.id, &result);
    result
}

/// Deletes the `www` project `project` names: its dev server is stopped
/// first (a running one holds files open, and the move to the Recycle Bin
/// would fail on them), the folder goes to the bin, its history and pins
/// are forgotten, and its vhost is dropped. Linked projects are refused —
/// those are only ever unlinked.
///
/// Holds the project's key, `vhosts` and the dev server's own key for the
/// whole of it, so nothing can start the dev server again in between.
/// Blocks for as long as the stop takes.
pub fn delete(ctx: &Ctx, project: &str, actor: Actor) -> Result<(), AppError> {
    let project = resolve(ctx, project)?;
    let id = project.id;
    let dev_id = dev_servers::service_id(&id);
    let held = take(
        ctx,
        &[
            project_key(&id),
            VHOSTS_KEY.to_string(),
            ops_lock::service_key(&dev_id),
        ],
        &actor,
        "delete",
    )?;

    let result = (|| {
        if let Ok(dev) = ctx.services.find(&dev_id) {
            if dev.info().status != ServiceStatus::Stopped {
                // Its key is held above, so straight to the service.
                let stopped = dev.stop();
                lifecycle::record(
                    ctx,
                    actor.clone(),
                    Domain::DevServers,
                    "stop",
                    &dev_id,
                    &stopped,
                );
                stopped?;
            }
        }
        ctx.hosting.trash(&id)?;
        if let Ok(db) = ctx.db() {
            if let Err(err) = db::projects::forget(&lock(&db.0), &id) {
                log::warn!("deleted {id} but couldn't forget its history: {err}");
            }
        }
        sync_locked(ctx, &actor);
        Ok(())
    })();
    drop(held);
    record(ctx, actor, "delete", &id, &result);
    result
}

/// Serves the project `project` names as `framework` (an id) or from
/// `docroot` (a subfolder, "Custom") — or, with neither, goes back to what
/// detection says. Live at once: the vhosts are rewritten and a running
/// nginx reloaded. Reported as `project.framework_changed` when the user
/// did it.
pub fn set_framework(
    ctx: &Ctx,
    project: &str,
    framework: Option<String>,
    docroot: Option<String>,
    actor: Actor,
) -> Result<(), AppError> {
    let choice = choice(framework, docroot)?;
    let project = resolve(ctx, project)?;
    let held = take(
        ctx,
        &[project_key(&project.id), VHOSTS_KEY.to_string()],
        &actor,
        "set_framework",
    )?;
    let result = store_framework(&project.id, choice);
    if result.is_ok() {
        sync_locked(ctx, &actor);
    }
    drop(held);
    record(ctx, actor.clone(), "set_framework", &project.id, &result);
    let change = result?;
    if actor == Actor::Ui {
        let (name, payload) =
            telemetry::framework_event(&change.detected_framework, change.choice.as_ref());
        ctx.record_telemetry("project.framework_changed", Some(&name), payload);
    }
    Ok(())
}

/// Re-reads the user's own `etc\frameworks.json` — the only way an edit to
/// it takes effect without restarting — and re-serves every project, since
/// any of them may now be detected differently. Returns the frameworks as
/// they now stand.
pub fn reload_frameworks(ctx: &Ctx, actor: Actor) -> Result<FrameworkCatalog, AppError> {
    frameworks::reload();
    sync(ctx, actor);
    framework_catalog()
}

/// Creates a new project called `name` under `www_root()` from `template`,
/// then serves it. Can take a while (Laravel resolves and downloads its
/// Composer dependencies over the network); holds the project's key the
/// whole time, so a second create of the same name waits and then fails on
/// the existing folder.
///
/// A template built with Composer gets one installed first, through
/// `composer::ensure_installed`, **before** the project's key is taken: that
/// install re-points the global link under `php_path`, and no key is asked
/// for while another is held.
pub async fn create(ctx: &Ctx, name: &str, template: &str, actor: Actor) -> Result<(), AppError> {
    let result = create_unrecorded(ctx, name, template, &actor).await;
    if result.is_ok() {
        sync(ctx, actor.clone());
    }
    record(ctx, actor, "create", name, &result);
    result
}

/// [`create`] up to the scaffold: checks, tools, then the project's key.
async fn create_unrecorded(
    ctx: &Ctx,
    name: &str,
    template: &str,
    actor: &Actor,
) -> Result<(), AppError> {
    // Checked before anything is downloaded: a bad name or an existing
    // folder shouldn't cost a Composer install.
    let template = scaffold::check_new(name, template)?;
    if template.needs_composer() {
        composer::ensure_installed(ctx, actor.clone()).await?;
    }
    let _held = take(ctx, &[project_key(name)], actor, "create")?;
    scaffold::create_project(name, template.id).await
}

// ------------------------------------------------------------------ opening

/// Opens the project's site in the default browser. The domain comes from
/// the scan, never from the caller, so the OS is never asked to open
/// something Rezure didn't detect.
///
/// A `proxy` project with Open-starts-it on (the default) has its dev server
/// started first, and the browser is only opened once that answers — a tab
/// opened sooner would land on the "not running" page. If it fails to come
/// up, the browser isn't opened at all and the error says why. Blocks for
/// as long as that takes.
pub fn open_site(ctx: &Ctx, project: &str, actor: Actor) -> Result<(), AppError> {
    let project = resolve(ctx, project)?;
    if project.serve == ServeProfile::Proxy {
        let specs = sync(ctx, actor.clone());
        if dev_servers::starts_on_open(project.serve, &project.id, &specs) {
            dev_servers::start_and_wait(ctx, &project.id, actor)?;
        }
    }
    launcher::open_site(&project.id)?;
    mark_opened(ctx, &project.id);
    Ok(())
}

/// Opens the project folder in Explorer.
pub fn open_folder(ctx: &Ctx, project: &str) -> Result<(), AppError> {
    let project = resolve(ctx, project)?;
    launcher::open_folder(&project.id)?;
    mark_opened(ctx, &project.id);
    Ok(())
}

/// Opens a terminal in the project folder, with this project's effective
/// PHP and Node.js versions (its own pins, or the global active ones) put
/// first on the new terminal's `PATH` — see `launcher::open_terminal`.
pub fn open_terminal(ctx: &Ctx, project: &str) -> Result<(), AppError> {
    let project = resolve(ctx, project)?;
    let (php_pin, node_pin) = terminal_pins(ctx, &project.id);
    launcher::open_terminal(&project.id, php_pin.as_deref(), node_pin.as_deref())?;
    mark_opened(ctx, &project.id);
    Ok(())
}

/// Opens the project folder in the code editor chosen in Settings (VS Code
/// unless changed) — see `services::editors`. The folder comes from the
/// scan, never from the caller.
pub fn open_editor(ctx: &Ctx, project: &str) -> Result<(), AppError> {
    let project = resolve(ctx, project)?;
    let editor = lock(&ctx.settings.0).code_editor;
    editors::open(editor, std::path::Path::new(&project.path))?;
    mark_opened(ctx, &project.id);
    Ok(())
}

/// This project's PHP and Node.js version overrides, for
/// `launcher::open_terminal`. Best-effort: a SQLite hiccup degrades to "no
/// pin" (the global active version), not a terminal that fails to open.
fn terminal_pins(ctx: &Ctx, id: &str) -> (Option<String>, Option<String>) {
    let Ok(db) = ctx.db() else {
        return (None, None);
    };
    let conn = lock(&db.0);
    let php = db::projects::php_version_for(&conn, id).unwrap_or_else(|err| {
        log::warn!("failed to load {id}'s PHP version override: {err}");
        None
    });
    let node = db::projects::node_version_for(&conn, id).unwrap_or_else(|err| {
        log::warn!("failed to load {id}'s Node.js version override: {err}");
        None
    });
    (php, node)
}

/// Best-effort history write — the open itself already succeeded by the
/// time this runs, so a database hiccup here must not fail it.
fn mark_opened(ctx: &Ctx, id: &str) {
    let Ok(db) = ctx.db() else {
        return;
    };
    if let Err(err) = db::projects::record_opened(&lock(&db.0), id) {
        log::warn!("failed to record {id} as opened: {err}");
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::config::dev_servers::DevServerStore;
    use crate::config::project_frameworks::OverrideStore;
    use crate::services::projects::{scan_dir, FakeHosting};
    use crate::services::{Service, ServiceHandle, ServiceInfo, ServiceManager};
    use crate::utils::snapshot::assert_snapshot;

    /// A throwaway `www` with one project of each kind the scan tells apart,
    /// plus the two things it must skip (a hidden folder and a loose file).
    /// Folder names are prefixed so none of them can already be in the
    /// machine's hosts file, which the scan reads.
    fn sample_www() -> PathBuf {
        let root = std::env::temp_dir().join(format!("rezure-fnd01-www-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let files: &[(&str, &str)] = &[
            ("fnd01-blog/artisan", ""),
            ("fnd01-blog/public/index.php", "<?php"),
            (
                "fnd01-blog/composer.json",
                r#"{"require":{"php":"^8.2","laravel/framework":"^11.0"}}"#,
            ),
            ("fnd01-legacy/index.php", "<?php"),
            (
                "fnd01-legacy/composer.json",
                r#"{"require":{"php":"^7.4"}}"#,
            ),
            ("fnd01-landing/index.html", "<!doctype html>"),
            (
                "fnd01-spa/package.json",
                r#"{"scripts":{"dev":"vite"},"dependencies":{"vue":"^3.5"},"devDependencies":{"vite":"^6.0"},"engines":{"node":">=20"}}"#,
            ),
            ("fnd01-wp/wp-config.php", "<?php"),
            ("fnd01-api/public/index.php", "<?php"),
            ("fnd01 bad name/index.php", "<?php"),
            (".fnd01-hidden/index.php", "<?php"),
            ("fnd01-readme.txt", "not a project"),
        ];
        for (relative, content) in files {
            let path = root.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
        root
    }

    fn scan(root: &Path) -> Vec<ProjectInfo> {
        let mut detected = scan_dir(
            root,
            &frameworks::builtin_registry(),
            &OverrideStore::default(),
            &DevServerStore::default(),
        )
        .unwrap();
        detected.sort_by_key(|p| p.name.to_lowercase());
        detected
    }

    fn installed() -> project_stack::Installed {
        project_stack::Installed {
            php: vec!["8.3.33".to_string(), "8.2.29".to_string()],
            php_active: Some("8.3.33".to_string()),
            node: vec![("22.11.0".to_string(), Some("10.9.0".to_string()))],
            node_active: Some("22.11.0".to_string()),
            services: Vec::new(),
        }
    }

    /// Paths in the output start with the temp folder, which differs per
    /// machine and per run.
    fn without_root(json: &str, root: &Path) -> String {
        let escaped = root.display().to_string().replace('\\', "\\\\");
        json.replace(&escaped, "<www>")
    }

    /// The TahapFND-01 baseline, now run against `merge_saved_state` here:
    /// the scan, the SQLite merge and the stack annotation `list` does. The
    /// merge no longer records projects as seen (that's
    /// `refresh_and_list`'s), and the output mustn't notice.
    #[test]
    fn list_projects_matches_the_baseline() {
        let root = sample_www();
        let mut detected = scan(&root);

        let conn = db::init_migrations_for_test();
        db::projects::set_php_version(&conn, "fnd01-blog", Some("8.2.29")).unwrap();
        db::projects::set_php_version(&conn, "fnd01-legacy", Some("7.4.33")).unwrap();
        db::projects::set_node_version(&conn, "fnd01-spa", Some("22.11.0")).unwrap();
        db::projects::record_opened(&conn, "fnd01-blog").unwrap();
        db::projects::record_opened(&conn, "fnd01-blog").unwrap();
        conn.execute(
            "UPDATE projects SET last_opened_at = 1700000000 WHERE id = 'fnd01-blog'",
            [],
        )
        .unwrap();

        merge_saved_state(&conn, &mut detected);
        project_stack::annotate(&mut detected, &installed());

        let json = serde_json::to_string_pretty(&detected).unwrap();
        let _ = fs::remove_dir_all(&root);
        assert_snapshot("list_projects.json", &without_root(&json, &root));
    }

    /// A service that's running or not, noting its stops in a shared log.
    struct Fake {
        id: &'static str,
        running: AtomicBool,
        log: Arc<Mutex<Vec<String>>>,
    }

    impl Service for Fake {
        fn id(&self) -> &str {
            self.id
        }
        fn info(&self) -> ServiceInfo {
            ServiceInfo {
                id: self.id.to_string(),
                name: self.id.to_string(),
                category: "Test".to_string(),
                status: if self.running.load(Ordering::SeqCst) {
                    ServiceStatus::Running
                } else {
                    ServiceStatus::Stopped
                },
                version: String::new(),
                port: 80,
                cpu_percent: None,
                cpu_history: Vec::new(),
                workers: None,
                ports: vec![80],
                installed: true,
                install_id: None,
                web_url: None,
                endpoint: None,
            }
        }
        fn start(&self) -> Result<ServiceInfo, AppError> {
            self.running.store(true, Ordering::SeqCst);
            Ok(self.info())
        }
        fn stop(&self) -> Result<ServiceInfo, AppError> {
            lock(&self.log).push(format!("stop:{}", self.id));
            self.running.store(false, Ordering::SeqCst);
            Ok(self.info())
        }
    }

    struct Setup {
        ctx: Ctx,
        hosting: Arc<FakeHosting>,
        _www: Www,
    }

    struct Www(PathBuf);

    impl Drop for Www {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// One `www` project, `shop`, behind a [`FakeHosting`] whose
    /// `write_vhosts` reports a change; nginx running, and `shop`'s dev
    /// server running too.
    fn setup() -> Setup {
        let root = std::env::temp_dir().join(format!("rezure-fnd08-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(root.join("shop")).unwrap();
        fs::write(root.join("shop").join("index.php"), "<?php").unwrap();
        let hosting = Arc::new(FakeHosting::with(scan(&root)));
        hosting.changed.store(true, Ordering::SeqCst);
        let service = |id: &'static str| -> ServiceHandle {
            Arc::new(Fake {
                id,
                running: AtomicBool::new(true),
                log: Arc::clone(&hosting.log),
            })
        };
        let manager = ServiceManager::new(vec![service("nginx"), service("dev-shop")]);
        let (ctx, _) = Ctx::for_test(manager);
        Setup {
            ctx: ctx.with_hosting(hosting.clone()),
            hosting,
            _www: Www(root),
        }
    }

    #[test]
    fn list_only_reads_while_refresh_and_list_syncs_and_reloads() {
        let s = setup();

        let listed = list(&s.ctx).unwrap();
        assert_eq!(listed[0].id, "shop");
        assert_eq!(s.hosting.calls(), ["scan"]);
        assert!(s.ctx.activity.after(0).is_empty());

        refresh_and_list(&s.ctx, Actor::Ui).unwrap();
        assert_eq!(
            s.hosting.calls(),
            ["scan", "write_vhosts", "reload_nginx", "scan"]
        );
        // A real vhost change is the one sync worth recording.
        assert_eq!(s.ctx.activity.after(0)[0].action, "sync_vhosts");
    }

    #[test]
    fn nothing_changed_means_no_reload() {
        let s = setup();
        s.hosting.changed.store(false, Ordering::SeqCst);

        sync(&s.ctx, Actor::Ui);

        assert_eq!(s.hosting.calls(), ["write_vhosts"]);
        assert!(s.ctx.activity.after(0).is_empty());
    }

    #[test]
    fn delete_stops_the_dev_server_before_the_folder_goes() {
        let s = setup();

        delete(&s.ctx, "shop", Actor::Ui).unwrap();

        let calls = s.hosting.calls();
        let stop = calls.iter().position(|c| c == "stop:dev-shop").unwrap();
        let trash = calls.iter().position(|c| c == "trash:shop").unwrap();
        assert!(stop < trash, "{calls:?}");
        let actions: Vec<(Domain, String)> = s
            .ctx
            .activity
            .after(0)
            .into_iter()
            .map(|e| (e.domain, e.action))
            .collect();
        assert_eq!(
            actions,
            [
                (Domain::DevServers, "stop".to_string()),
                (Domain::Projects, "sync_vhosts".to_string()),
                (Domain::Projects, "delete".to_string()),
            ]
        );
        assert!(s.ctx.ops.holder(&project_key("shop")).is_none());
    }

    #[test]
    fn a_pin_to_an_uninstalled_version_is_refused_before_anything_is_written() {
        let s = setup();

        let err = set_php_version(&s.ctx, "shop", Some("9.9.99"), Actor::Ui).unwrap_err();

        assert!(
            matches!(err, AppError::PhpVersionNotFound { .. }),
            "{err:?}"
        );
        let conn = lock(&s.ctx.db().unwrap().0);
        assert!(db::projects::fetch_php_versions(&conn).unwrap().is_empty());
        assert!(!s.hosting.calls().contains(&"write_vhosts".to_string()));
    }

    #[test]
    fn clearing_a_pin_writes_it_resyncs_and_records_it() {
        let s = setup();

        set_php_version(&s.ctx, "SHOP", None, Actor::Ui).unwrap();

        assert!(s.hosting.calls().contains(&"write_vhosts".to_string()));
        let last = s.ctx.activity.after(0).pop().unwrap();
        assert_eq!(
            (
                last.action.as_str(),
                last.target.as_str(),
                last.detail.as_deref()
            ),
            ("pin_php", "shop", Some("cleared"))
        );
    }

    fn block_on<F: std::future::Future>(future: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(future)
    }

    /// A bad name is refused before any key is taken or anything (Composer
    /// for a Laravel template) is downloaded.
    #[test]
    fn a_bad_name_is_refused_before_any_key_or_download() {
        let s = setup();

        let err = block_on(create(&s.ctx, "Bad Name", "laravel", Actor::Ui)).unwrap_err();

        assert!(matches!(err, AppError::InvalidProjectName(_)), "{err:?}");
        let entries = s.ctx.activity.after(0);
        assert_eq!(entries.len(), 1, "{entries:?}");
        assert_eq!(
            (entries[0].domain, entries[0].action.as_str()),
            (Domain::Projects, "create")
        );
    }

    /// A template that needs no Composer never asks for `php_path`: the
    /// create goes through while someone else holds it.
    #[test]
    fn a_create_without_composer_never_waits_on_php_path() {
        let s = setup();
        let name = "rezure-test-mcp02-blank";
        let target = crate::services::projects::www_root().unwrap().join(name);
        let _ = fs::remove_dir_all(&target);
        let _path = s
            .ctx
            .ops
            .acquire(&["php_path"], Actor::Supervisor, "relink", Mode::Try)
            .unwrap();

        let result = block_on(create(&s.ctx, name, "blank-php", Actor::Ui));
        let _ = fs::remove_dir_all(&target);

        result.unwrap();
        assert!(s.ctx.ops.holder(&project_key(name)).is_none());
    }

    /// The Composer step runs before the project's key is taken: with that
    /// key held elsewhere, a Laravel create still installs Composer, then
    /// finds the key busy. Needs the network (a real Composer install when
    /// none is there). Run with:
    /// `cargo test --lib services::projects::actions::tests::composer_is_ensured_before_the_project_key -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn composer_is_ensured_before_the_project_key() {
        let s = setup();
        let name = "rezure-test-mcp02-laravel";
        let _project = s
            .ctx
            .ops
            .acquire(&[project_key(name)], Actor::Supervisor, "create", Mode::Try)
            .unwrap();

        let err = block_on(create(&s.ctx, name, "laravel", Actor::Ui)).unwrap_err();

        assert!(matches!(err, AppError::ServiceBusy { .. }), "{err:?}");
        assert!(scaffold::composer_installed());
    }
}
