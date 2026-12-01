//! The Manage tools (TahapMCP-10): Level 2 and up, no approval — start and
//! stop services, switch and install versions, create and link projects,
//! databases and connections, share.
//!
//! Each calls one action function with the AI app as `Actor::Mcp`, so the
//! lock, the activity entry (and the UI catching up), telemetry and the
//! busy check all happen as they do from Rezure's window. What comes back is
//! the state after the action, not a bare "ok".

use serde_json::{json, Value};

use super::{
    block_on, object, optional_bool, optional_string, project_arg, string_arg, to_value, Call,
    JobKind, ToolDef,
};
use crate::config::profiles::ProfileSource;
use crate::services::connections::{self, ConnectionRequest};
use crate::services::db_engine::Engine;
use crate::services::db_profiles::{self, AddProfile};
use crate::services::mcp::access::ToolMeta;
use crate::services::postgres_roles::{self, NewRole};
use crate::services::runtime::{self, Runtime};
use crate::services::{
    composer, database, dev_servers, hosts, installs, lifecycle, mariadb_catalog, msi,
    node_catalog, php, php_ext, php_ext_toggle, php_path, ports, postgres_catalog, projects, share,
};
use crate::utils::error::AppError;

/// The runtimes `install_version` installs.
pub const INSTALLABLE: &[&str] = &["php", "mariadb", "node", "postgres", "composer", "localdb"];

/// The runtimes `set_active_version` switches.
pub const SWITCHABLE: &[&str] = &["php", "node", "postgres", "composer"];

// ------------------------------------------------------------- services

fn service_schema() -> Value {
    object(
        json!({ "service": { "type": "string", "description": "A service's id or name: nginx, php, mariadb, postgres, sqlserver, mailpit... (see get_status)." } }),
        &["service"],
    )
}

pub const START_SERVICE: ToolDef = ToolDef {
    name: "start_service",
    title: "Start a service",
    description: "Starts one of Rezure's services and answers with its status after. A database \
                  waits until it accepts connections. If the user (or another app) is busy with \
                  it, says who - wait or ask them.",
    meta: ToolMeta::manage().idempotent(),
    job: JobKind::Long,
    input_schema: service_schema,
    run: start_service,
    summary: None,
};

pub const STOP_SERVICE: ToolDef = ToolDef {
    name: "stop_service",
    title: "Stop a service",
    description: "Stops one of Rezure's services cleanly (databases shut down properly) and \
                  answers with its status after.",
    meta: ToolMeta::manage().idempotent(),
    job: JobKind::Long,
    input_schema: service_schema,
    run: stop_service,
    summary: None,
};

pub const RESTART_SERVICE: ToolDef = ToolDef {
    name: "restart_service",
    title: "Restart a service",
    description: "Stops and starts one of Rezure's services, holding it the whole time so \
                  nothing else gets in between, and answers with its status after. Use it after \
                  changing PHP extensions or settings.",
    meta: ToolMeta::manage().idempotent(),
    job: JobKind::Long,
    input_schema: service_schema,
    run: restart_service,
    summary: None,
};

pub const FORCE_STOP_SERVICE: ToolDef = ToolDef {
    name: "force_stop_service",
    title: "Force-stop a service",
    description: "Kills one of Rezure's own services without its clean shutdown - only when \
                  stop_service hangs. A database killed this way needs crash recovery on its \
                  next start.",
    meta: ToolMeta::manage().marked_destructive(),
    job: JobKind::Long,
    input_schema: service_schema,
    run: force_stop_service,
    summary: None,
};

fn service_answer(info: crate::services::ServiceInfo) -> Result<Value, AppError> {
    Ok(json!({ "service": to_value(info)? }))
}

fn start_service(call: &Call<'_>) -> Result<Value, AppError> {
    service_answer(lifecycle::start(
        call.ctx,
        string_arg(call, "service")?,
        call.actor.clone(),
    )?)
}

fn stop_service(call: &Call<'_>) -> Result<Value, AppError> {
    service_answer(lifecycle::stop(
        call.ctx,
        string_arg(call, "service")?,
        call.actor.clone(),
    )?)
}

fn restart_service(call: &Call<'_>) -> Result<Value, AppError> {
    service_answer(lifecycle::restart(
        call.ctx,
        string_arg(call, "service")?,
        call.actor.clone(),
    )?)
}

fn force_stop_service(call: &Call<'_>) -> Result<Value, AppError> {
    let info = lifecycle::force_stop(call.ctx, string_arg(call, "service")?, call.actor.clone())?;
    let database = info.category.eq_ignore_ascii_case("database");
    let mut answer = service_answer(info)?;
    if database {
        answer["note"] = json!(
            "This database was killed without shutting down: its data folder will go through \
             crash recovery on the next start, which can take a while."
        );
    }
    Ok(answer)
}

// ----------------------------------------------------------- dev servers

fn project_schema() -> Value {
    object(
        json!({ "project": { "type": "string", "description": super::PROJECT_DESCRIPTION } }),
        &[],
    )
}

pub const START_DEV_SERVER: ToolDef = ToolDef {
    name: "start_dev_server",
    title: "Start a dev server",
    description: "Starts the dev server (npm run dev and the like) of a project Rezure serves \
                  through one, and answers with every dev server's state.",
    meta: ToolMeta::manage().idempotent(),
    job: JobKind::Long,
    input_schema: project_schema,
    run: start_dev_server,
    summary: None,
};

pub const STOP_DEV_SERVER: ToolDef = ToolDef {
    name: "stop_dev_server",
    title: "Stop a dev server",
    description: "Stops a project's dev server, and answers with every dev server's state.",
    meta: ToolMeta::manage().idempotent(),
    job: JobKind::Long,
    input_schema: project_schema,
    run: stop_dev_server,
    summary: None,
};

pub const STOP_ALL_DEV_SERVERS: ToolDef = ToolDef {
    name: "stop_all_dev_servers",
    title: "Stop every dev server",
    description: "Stops every running dev server.",
    meta: ToolMeta::manage().idempotent(),
    job: JobKind::Long,
    input_schema: super::no_arguments,
    run: stop_all_dev_servers,
    summary: None,
};

pub const INSTALL_DEV_DEPENDENCIES: ToolDef = ToolDef {
    name: "install_dev_dependencies",
    title: "Install a project's packages",
    description: "Runs the project's package manager install (npm/pnpm/yarn/bun, as its lock \
                  file says) so its dev server can start. Can take minutes: answers with a jobId \
                  if it does.",
    meta: ToolMeta::manage(),
    job: JobKind::Long,
    input_schema: project_schema,
    run: install_dev_dependencies,
    summary: None,
};

fn start_dev_server(call: &Call<'_>) -> Result<Value, AppError> {
    let project = project_arg(call)?;
    let rows = dev_servers::start_server(call.ctx, &project.id, call.actor.clone())?;
    Ok(json!({ "devServers": to_value(rows)? }))
}

fn stop_dev_server(call: &Call<'_>) -> Result<Value, AppError> {
    let project = project_arg(call)?;
    let rows = dev_servers::stop_server(call.ctx, &project.id, call.actor.clone())?;
    Ok(json!({ "devServers": to_value(rows)? }))
}

fn stop_all_dev_servers(call: &Call<'_>) -> Result<Value, AppError> {
    let rows = dev_servers::stop_all_servers(call.ctx, call.actor.clone());
    Ok(json!({ "devServers": to_value(rows)? }))
}

fn install_dev_dependencies(call: &Call<'_>) -> Result<Value, AppError> {
    let project = project_arg(call)?;
    let rows = dev_servers::install_dependencies(call.ctx, &project.id, call.actor.clone())?;
    Ok(json!({ "devServers": to_value(rows)? }))
}

// ------------------------------------------------------------------ ports

pub const FREE_PORT: ToolDef = ToolDef {
    name: "free_port",
    title: "Free a port",
    description: "Stops what holds a port only if it's a leftover of Rezure's own (an orphaned \
                  nginx or php-cgi from an earlier run). Anything else - another program, a \
                  Windows service, IIS - is left running and named, with how the user can stop \
                  it. Check port_holder first.",
    meta: ToolMeta::manage().marked_destructive(),
    job: JobKind::Long,
    input_schema: port_schema,
    run: free_port,
    summary: None,
};

fn port_schema() -> Value {
    object(
        json!({ "port": { "type": "integer", "minimum": 1, "maximum": 65535 } }),
        &["port"],
    )
}

fn free_port(call: &Call<'_>) -> Result<Value, AppError> {
    let port = super::port_arg(call)?;
    to_value(ports::free_owned(call.ctx, port, call.actor.clone())?)
}

// --------------------------------------------------------------- versions

pub const SET_ACTIVE_VERSION: ToolDef = ToolDef {
    name: "set_active_version",
    title: "Switch the active version",
    description: "Makes an installed PHP, Node.js, PostgreSQL or Composer version the active \
                  one: saved, the PATH link re-pointed, and a running PHP or PostgreSQL moved \
                  onto it. Answers with the full version and whether the restart worked. A \
                  project can pin its own PHP/Node instead (set_project_php_version).",
    meta: ToolMeta::manage().idempotent(),
    job: JobKind::Long,
    input_schema: switch_schema,
    run: set_active_version,
    summary: None,
};

fn switch_schema() -> Value {
    object(
        json!({
            "runtime": { "type": "string", "enum": SWITCHABLE },
            "version": { "type": "string", "description": "An installed version: 8.3 or 8.3.20 (list_php_versions, get_status)." }
        }),
        &["runtime", "version"],
    )
}

fn set_active_version(call: &Call<'_>) -> Result<Value, AppError> {
    let runtime: Runtime = super::choice(call, "runtime", SWITCHABLE)?;
    let outcome = runtime::switch_active(
        call.ctx,
        runtime,
        string_arg(call, "version")?,
        call.actor.clone(),
    )?;
    Ok(json!({
        "runtime": runtime,
        "active": outcome.version,
        "restarted": outcome.restarted,
        "restartError": outcome.restart_error.map(|err| err.to_string()),
    }))
}

pub const INSTALL_VERSION: ToolDef = ToolDef {
    name: "install_version",
    title: "Install a version",
    description: "Downloads and installs a version of PHP, MariaDB, Node.js, PostgreSQL, \
                  Composer or SQL Server LocalDB from Rezure's pinned catalogs (checksums \
                  verified) - see list_available_versions. Takes a while: answers with a jobId \
                  to follow (get_job) or stop (cancel_job). LocalDB needs the user to accept \
                  Microsoft's license in Rezure; it can't be installed from here.",
    meta: ToolMeta::manage().open_world(),
    job: JobKind::Cancellable,
    input_schema: install_schema,
    run: install_version,
    summary: None,
};

fn install_schema() -> Value {
    object(
        json!({
            "runtime": { "type": "string", "enum": INSTALLABLE },
            "version": { "type": "string", "description": "A version from list_available_versions." }
        }),
        &["runtime", "version"],
    )
}

fn install_version(call: &Call<'_>) -> Result<Value, AppError> {
    let runtime = super::choice::<String>(call, "runtime", INSTALLABLE)?;
    let version = string_arg(call, "version")?;
    let ctx = call.ctx;
    let actor = call.actor.clone();
    let installed = match runtime.as_str() {
        "php" => to_value(block_on(php::install_version(ctx, version, actor))??)?,
        "mariadb" => to_value(block_on(mariadb_catalog::install_version(
            ctx, version, actor,
        ))??)?,
        "node" => to_value(block_on(node_catalog::install_version(
            ctx, version, actor,
        ))??)?,
        "postgres" => to_value(block_on(postgres_catalog::install_version(
            ctx, version, actor,
        ))??)?,
        "composer" => to_value(block_on(composer::install_version(ctx, version, actor))??)?,
        // LocalDB is a Microsoft installer: its license is the user's to
        // accept, in Rezure, so it's never accepted here — the installer
        // refuses, and says so.
        _ => {
            let releases = msi::localdb_releases();
            let id = releases
                .iter()
                .find(|release| {
                    release.id == version
                        || release.release == version
                        || release.version == version
                })
                .map(|release| release.id.clone())
                .ok_or_else(|| AppError::InvalidChoice {
                    what: "LocalDB release".to_string(),
                    value: version.to_string(),
                    available: releases
                        .iter()
                        .map(|release| release.release.clone())
                        .collect(),
                })?;
            to_value(block_on(installs::install_binary(ctx, &id, false, actor))??)?
        }
    };
    Ok(json!({ "runtime": runtime, "version": version, "installed": installed }))
}

// --------------------------------------------------------------- projects

pub const SET_PROJECT_PHP_VERSION: ToolDef = ToolDef {
    name: "set_project_php_version",
    title: "Pin a project's PHP",
    description: "Serves one project with its own installed PHP version (it gets a php-cgi of \
                  its own), or, with version left out, back on the active one.",
    meta: ToolMeta::manage().idempotent(),
    job: JobKind::Long,
    input_schema: pin_schema,
    run: set_project_php_version,
    summary: None,
};

pub const SET_PROJECT_NODE_VERSION: ToolDef = ToolDef {
    name: "set_project_node_version",
    title: "Pin a project's Node.js",
    description: "Runs one project's terminal and dev server on its own installed Node.js \
                  version, or, with version left out, the active one.",
    meta: ToolMeta::manage().idempotent(),
    job: JobKind::Quick,
    input_schema: pin_schema,
    run: set_project_node_version,
    summary: None,
};

fn pin_schema() -> Value {
    object(
        json!({
            "project": { "type": "string", "description": super::PROJECT_DESCRIPTION },
            "version": { "type": ["string", "null"], "description": "An installed version; leave out (or null) to follow the active version." }
        }),
        &[],
    )
}

fn set_project_php_version(call: &Call<'_>) -> Result<Value, AppError> {
    let project = project_arg(call)?;
    let version = optional_string(call, "version")?;
    projects::set_php_version(call.ctx, &project.id, version, call.actor.clone())?;
    Ok(json!({
        "project": project.id,
        "phpVersion": version.unwrap_or("follows the active version"),
    }))
}

fn set_project_node_version(call: &Call<'_>) -> Result<Value, AppError> {
    let project = project_arg(call)?;
    let version = optional_string(call, "version")?;
    projects::set_node_version(call.ctx, &project.id, version, call.actor.clone())?;
    Ok(json!({
        "project": project.id,
        "nodeVersion": version.unwrap_or("follows the active version"),
    }))
}

pub const SET_PROJECT_FRAMEWORK: ToolDef = ToolDef {
    name: "set_project_framework",
    title: "Set a project's framework",
    description: "Serves a project as a given framework (an id from list_project_templates' \
                  frameworks) and optionally a docroot inside its folder, or, with framework \
                  left out, back to what detection says. nginx is reloaded for it.",
    meta: ToolMeta::manage().idempotent(),
    job: JobKind::Quick,
    input_schema: framework_schema,
    run: set_project_framework,
    summary: None,
};

fn framework_schema() -> Value {
    object(
        json!({
            "project": { "type": "string", "description": super::PROJECT_DESCRIPTION },
            "framework": { "type": ["string", "null"] },
            "docroot": { "type": ["string", "null"], "description": "A folder inside the project, relative to it (public)." }
        }),
        &[],
    )
}

fn set_project_framework(call: &Call<'_>) -> Result<Value, AppError> {
    let project = project_arg(call)?;
    let framework = optional_string(call, "framework")?.map(str::to_string);
    let docroot = optional_string(call, "docroot")?.map(str::to_string);
    projects::set_framework(
        call.ctx,
        &project.id,
        framework.clone(),
        docroot.clone(),
        call.actor.clone(),
    )?;
    Ok(json!({
        "project": project.id,
        "framework": framework.unwrap_or_else(|| "detected".to_string()),
        "docroot": docroot,
    }))
}

pub const CREATE_PROJECT: ToolDef = ToolDef {
    name: "create_project",
    title: "Create a project",
    description: "Creates a new project in Rezure's www folder from a template \
                  (list_project_templates): Laravel through Composer (installed first if \
                  needed), WordPress, plain PHP and so on, then serves it at http://<name>.test. \
                  Can take minutes: answers with a jobId if it does.",
    meta: ToolMeta::manage().open_world(),
    job: JobKind::Long,
    input_schema: create_project_schema,
    run: create_project,
    summary: None,
};

fn create_project_schema() -> Value {
    object(
        json!({
            "name": { "type": "string", "description": "Lowercase letters, digits and dashes; also the folder and the domain." },
            "template": { "type": "string", "description": "A template id from list_project_templates." }
        }),
        &["name", "template"],
    )
}

fn create_project(call: &Call<'_>) -> Result<Value, AppError> {
    let name = string_arg(call, "name")?;
    let template = string_arg(call, "template")?;
    block_on(projects::create(
        call.ctx,
        name,
        template,
        call.actor.clone(),
    ))??;
    Ok(json!({
        "created": name,
        "template": template,
        "url": format!("http://{name}.test"),
        "note": "list_projects shows it with its folder; sync_hosts adds the domain to Windows' hosts file if it doesn't resolve yet.",
    }))
}

pub const LINK_PROJECT: ToolDef = ToolDef {
    name: "link_project",
    title: "Link a folder as a project",
    description: "Serves a folder outside Rezure's www folder as a project, without moving or \
                  copying it. The folder must exist; name, domain, framework and docroot are \
                  worked out when left out.",
    meta: ToolMeta::manage(),
    job: JobKind::Quick,
    input_schema: link_schema,
    run: link_project,
    summary: None,
};

fn link_schema() -> Value {
    object(
        json!({
            "path": { "type": "string", "description": "The absolute path of the project's folder." },
            "name": { "type": "string" },
            "domain": { "type": "string", "description": "Ends in .test." },
            "framework": { "type": "string" },
            "docroot": { "type": "string" }
        }),
        &["path"],
    )
}

fn link_project(call: &Call<'_>) -> Result<Value, AppError> {
    let path = string_arg(call, "path")?;
    let owned = |name| -> Result<Option<String>, AppError> {
        Ok(optional_string(call, name)?.map(str::to_string))
    };
    projects::link(
        call.ctx,
        path,
        owned("name")?,
        owned("domain")?,
        owned("framework")?,
        owned("docroot")?,
        call.actor.clone(),
    )?;
    Ok(json!({ "linked": path, "note": "list_projects shows it with its URL." }))
}

pub const UNLINK_PROJECT: ToolDef = ToolDef {
    name: "unlink_project",
    title: "Unlink a project",
    description: "Stops serving a linked project. Its folder and files are left exactly as \
                  they are - only Rezure's pointer to it goes.",
    meta: ToolMeta::manage(),
    job: JobKind::Quick,
    input_schema: project_schema,
    run: unlink_project,
    summary: None,
};

fn unlink_project(call: &Call<'_>) -> Result<Value, AppError> {
    let project = project_arg(call)?;
    projects::unlink(call.ctx, &project.id, call.actor.clone())?;
    Ok(json!({ "unlinked": project.id, "folderKept": project.path }))
}

pub const SYNC_HOSTS: ToolDef = ToolDef {
    name: "sync_hosts",
    title: "Update the hosts file",
    description: "Writes every project's .test domain into Windows' hosts file. Windows asks the \
                  user for administrator permission (UAC) when something changes; if they \
                  decline, nothing is written.",
    meta: ToolMeta::manage().idempotent(),
    job: JobKind::Long,
    input_schema: super::no_arguments,
    run: sync_hosts,
    summary: None,
};

fn sync_hosts(call: &Call<'_>) -> Result<Value, AppError> {
    let changed = hosts::sync(call.ctx, call.actor.clone())?;
    Ok(json!({ "changed": changed }))
}

pub const SHARE_PROJECT: ToolDef = ToolDef {
    name: "share_project",
    title: "Share a project publicly",
    description: "Opens a public https://*.trycloudflare.com address for a project through a \
                  Cloudflare tunnel. Anyone with the link can open the site while it's shared - \
                  tell the user. Answers with the URL.",
    meta: ToolMeta::manage().open_world(),
    job: JobKind::Long,
    input_schema: project_schema,
    run: share_project,
    summary: None,
};

pub const STOP_SHARING: ToolDef = ToolDef {
    name: "stop_sharing",
    title: "Stop sharing a project",
    description: "Closes a project's public address.",
    meta: ToolMeta::manage().idempotent(),
    job: JobKind::Quick,
    input_schema: project_schema,
    run: stop_sharing,
    summary: None,
};

fn share_project(call: &Call<'_>) -> Result<Value, AppError> {
    let project = project_arg(call)?;
    let url = block_on(share::share_project(
        call.ctx,
        &project.id,
        call.actor.clone(),
    ))??;
    Ok(json!({
        "project": project.id,
        "url": url,
        "note": "Anyone with this link can open the site until sharing stops (stop_sharing, or closing Rezure).",
    }))
}

fn stop_sharing(call: &Call<'_>) -> Result<Value, AppError> {
    let project = project_arg(call)?;
    share::stop_sharing(call.ctx, &project.id, call.actor.clone());
    Ok(json!({ "project": project.id, "shared": false }))
}

// --------------------------------------------------------------------- PHP

pub const SET_PHP_EXTENSION: ToolDef = ToolDef {
    name: "set_php_extension",
    title: "Turn a PHP extension on or off",
    description: "Turns one of a PHP version's bundled extensions (intl, gd, pdo_pgsql...) on or \
                  off. It takes effect when PHP next starts: the answer says whether a running \
                  PHP needs restart_service.",
    meta: ToolMeta::manage().idempotent(),
    job: JobKind::Quick,
    input_schema: extension_toggle_schema,
    run: set_php_extension,
    summary: None,
};

fn extension_toggle_schema() -> Value {
    object(
        json!({
            "php_version": { "type": "string", "description": "An installed PHP version." },
            "extension": { "type": "string", "description": "The extension's id: intl, gd, sodium..." },
            "enabled": { "type": "boolean" }
        }),
        &["php_version", "extension", "enabled"],
    )
}

fn set_php_extension(call: &Call<'_>) -> Result<Value, AppError> {
    let enabled = optional_bool(call, "enabled")?.ok_or_else(|| AppError::InvalidArgument {
        name: "enabled".to_string(),
        reason: "required, true or false".to_string(),
    })?;
    let outcome = php_ext_toggle::set_enabled(
        call.ctx,
        string_arg(call, "php_version")?,
        string_arg(call, "extension")?,
        enabled,
        call.actor.clone(),
    )?;
    to_value(outcome)
}

pub const INSTALL_PHP_EXTENSION: ToolDef = ToolDef {
    name: "install_php_extension",
    title: "Install a PECL extension",
    description: "Downloads a PECL extension Rezure knows (redis, xdebug, imagick...) for a PHP \
                  version, verified against its pinned checksum. Answers with that version's \
                  PECL extensions after.",
    meta: ToolMeta::manage().open_world(),
    job: JobKind::Long,
    input_schema: extension_install_schema,
    run: install_php_extension,
    summary: None,
};

fn extension_install_schema() -> Value {
    object(
        json!({
            "extension": { "type": "string" },
            "php_version": { "type": "string" }
        }),
        &["extension", "php_version"],
    )
}

fn install_php_extension(call: &Call<'_>) -> Result<Value, AppError> {
    let extensions = block_on(php_ext::install_extension(
        call.ctx,
        string_arg(call, "extension")?,
        string_arg(call, "php_version")?,
        call.actor.clone(),
    ))??;
    Ok(json!({ "extensions": to_value(extensions)? }))
}

pub const ENABLE_PHP_PATH: ToolDef = ToolDef {
    name: "enable_php_path",
    title: "Put Rezure's PHP on PATH",
    description: "Puts Rezure's active PHP (and Composer, Node.js) first on the user's PATH, so \
                  php -v in a new terminal is Rezure's. The answer names other PHP installs it \
                  now shadows.",
    meta: ToolMeta::manage().idempotent(),
    job: JobKind::Quick,
    input_schema: super::no_arguments,
    run: enable_php_path,
    summary: None,
};

pub const DISABLE_PHP_PATH: ToolDef = ToolDef {
    name: "disable_php_path",
    title: "Take Rezure's PHP off PATH",
    description: "Removes Rezure's PHP from the user's PATH.",
    meta: ToolMeta::manage().idempotent(),
    job: JobKind::Quick,
    input_schema: super::no_arguments,
    run: disable_php_path,
    summary: None,
};

fn enable_php_path(call: &Call<'_>) -> Result<Value, AppError> {
    to_value(php_path::set_enabled(call.ctx, true, call.actor.clone())?)
}

fn disable_php_path(call: &Call<'_>) -> Result<Value, AppError> {
    to_value(php_path::set_enabled(call.ctx, false, call.actor.clone())?)
}

// -------------------------------------------------------------- databases

pub const CREATE_DATABASE: ToolDef = ToolDef {
    name: "create_database",
    title: "Create a database",
    description: "Creates an empty database on the server the Databases page points at \
                  (database_info). Without a collation, the server's first offered one is used.",
    meta: ToolMeta::manage(),
    job: JobKind::Quick,
    input_schema: create_database_schema,
    run: create_database,
    summary: None,
};

fn create_database_schema() -> Value {
    object(
        json!({
            "name": { "type": "string", "description": "Letters, digits and underscores." },
            "collation": { "type": "string" }
        }),
        &["name"],
    )
}

fn create_database(call: &Call<'_>) -> Result<Value, AppError> {
    let name = string_arg(call, "name")?;
    let collation = match optional_string(call, "collation")? {
        Some(collation) => collation.to_string(),
        None => database::list_collations()?
            .into_iter()
            .next()
            .ok_or_else(|| AppError::InvalidArgument {
                name: "collation".to_string(),
                reason: "the server offers none - pass one".to_string(),
            })?,
    };
    database::create(call.ctx, name, &collation, call.actor.clone())?;
    Ok(json!({ "created": name, "collation": collation }))
}

pub const CREATE_POSTGRES_ROLE: ToolDef = ToolDef {
    name: "create_postgres_role",
    title: "Create a PostgreSQL user",
    description: "Creates a login role on Rezure's PostgreSQL, optionally with a database it \
                  owns. No password here: Rezure's PostgreSQL trusts local connections, and a \
                  password is set with set_postgres_role_password (Full access).",
    meta: ToolMeta::manage(),
    job: JobKind::Quick,
    input_schema: role_schema,
    run: create_postgres_role,
    summary: None,
};

fn role_schema() -> Value {
    object(
        json!({
            "name": { "type": "string" },
            "can_create_db": { "type": "boolean", "default": false },
            "database": { "type": "string", "description": "A database to create, owned by the new role." }
        }),
        &["name"],
    )
}

fn create_postgres_role(call: &Call<'_>) -> Result<Value, AppError> {
    let role = NewRole {
        name: string_arg(call, "name")?.to_string(),
        password: None,
        can_create_db: optional_bool(call, "can_create_db")?.unwrap_or(false),
        database: optional_string(call, "database")?.map(str::to_string),
    };
    let roles = postgres_roles::create_role(call.ctx, &role, call.actor.clone())?;
    Ok(json!({ "roles": to_value(roles)? }))
}

pub const SWITCH_DB_PROFILE: ToolDef = ToolDef {
    name: "switch_db_profile",
    title: "Switch the database profile",
    description: "Runs Rezure's MySQL/MariaDB server against another data folder (profile, see \
                  list_db_profiles), with a binary matching the version that wrote it. The \
                  server restarts; a failed start rolls back to the previous profile.",
    meta: ToolMeta::manage(),
    job: JobKind::Long,
    input_schema: profile_schema,
    run: switch_db_profile,
    summary: None,
};

pub(super) fn profile_schema() -> Value {
    object(
        json!({ "profile": { "type": "string", "description": "A profile's id or name (list_db_profiles)." } }),
        &["profile"],
    )
}

fn switch_db_profile(call: &Call<'_>) -> Result<Value, AppError> {
    to_value(db_profiles::switch(
        call.ctx,
        string_arg(call, "profile")?,
        call.actor.clone(),
    )?)
}

pub const USE_LOCAL_DB_PROFILE: ToolDef = ToolDef {
    name: "use_local_db_profile",
    title: "Point Databases at the local server",
    description: "Points the Databases page (and database_info, create_database...) back at \
                  Rezure's own MySQL/MariaDB, away from a saved remote connection.",
    meta: ToolMeta::manage().idempotent(),
    job: JobKind::Quick,
    input_schema: super::no_arguments,
    run: use_local_db_profile,
    summary: None,
};

fn use_local_db_profile(call: &Call<'_>) -> Result<Value, AppError> {
    to_value(connections::use_local(call.ctx, call.actor.clone())?)
}

pub const ADD_DB_PROFILE: ToolDef = ToolDef {
    name: "add_db_profile",
    title: "Add a database profile",
    description: "Registers an existing MySQL/MariaDB data folder (another tool's, found with \
                  list_db_profiles or inspect_db_dir) as a profile Rezure can run. Nothing in \
                  the folder is changed or copied. Switch to it with switch_db_profile. A \
                  folder list_db_profiles detected (Laragon's or XAMPP's, in their usual place) \
                  keeps running on that tool's own server build; any other folder runs on a \
                  matching build Rezure installed (MariaDB from install_version). Rezure never \
                  runs a server binary from a path an AI app names: a folder elsewhere that \
                  needs its own MySQL build is added by the user from Rezure's Databases page.",
    meta: ToolMeta::manage(),
    job: JobKind::Quick,
    input_schema: add_profile_schema,
    run: add_db_profile,
    summary: None,
};

fn add_profile_schema() -> Value {
    object(
        json!({
            "name": { "type": "string" },
            "datadir_path": { "type": "string", "description": "The absolute path of the data folder (the one holding ibdata1)." },
            "engine": { "type": "string", "enum": ["mysql", "mariadb"], "description": "Detected from the folder when left out." },
            "version": { "type": "string", "description": "The major.minor that wrote it (inspect_db_dir)." },
            "port": { "type": "integer", "minimum": 1, "maximum": 65535 }
        }),
        &["name", "datadir_path", "version", "port"],
    )
}

fn add_db_profile(call: &Call<'_>) -> Result<Value, AppError> {
    let engine = match optional_string(call, "engine")? {
        None => None,
        Some(_) => Some(super::choice::<Engine>(
            call,
            "engine",
            &["mysql", "mariadb"],
        )?),
    };
    let datadir_path = string_arg(call, "datadir_path")?.to_string();
    // The build (and its my.ini) only ever comes from a folder Rezure found
    // itself in Laragon's or XAMPP's usual place — never from a path the AI
    // app sent, since switching to the profile runs that binary.
    let detected = db_profiles::detect()
        .into_iter()
        .find(|found| same_folder(&found.datadir_path, &datadir_path));
    let request = AddProfile {
        name: string_arg(call, "name")?.to_string(),
        engine,
        version: string_arg(call, "version")?.to_string(),
        port: super::port_arg(call)?,
        source: detected
            .as_ref()
            .map_or(ProfileSource::Custom, |found| found.source),
        binary_dir: detected.as_ref().and_then(|found| found.binary_dir.clone()),
        defaults_file: detected.and_then(|found| found.defaults_file),
        datadir_path,
    };
    let profiles = db_profiles::add_profile(call.ctx, request, call.actor.clone())?;
    Ok(json!({ "profiles": to_value(profiles)? }))
}

/// Whether `a` and `b` name the same folder, however they're spelled.
fn same_folder(a: &str, b: &str) -> bool {
    let spell = |path: &str| {
        path.trim()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_lowercase()
    };
    spell(a) == spell(b)
}

// ------------------------------------------------------------ connections

pub const USE_DB_CONNECTION: ToolDef = ToolDef {
    name: "use_db_connection",
    title: "Point Databases at a connection",
    description: "Points the Databases page (and database_info, create_database...) at a saved \
                  connection (list_db_connections).",
    meta: ToolMeta::manage().idempotent(),
    job: JobKind::Quick,
    input_schema: connection_schema,
    run: use_db_connection,
    summary: None,
};

pub(super) fn connection_schema() -> Value {
    object(
        json!({ "connection": { "type": "string", "description": "A saved connection's id or name." } }),
        &["connection"],
    )
}

fn use_db_connection(call: &Call<'_>) -> Result<Value, AppError> {
    to_value(connections::use_connection(
        call.ctx,
        string_arg(call, "connection")?,
        call.actor.clone(),
    )?)
}

fn new_connection_schema() -> Value {
    object(
        json!({
            "name": { "type": "string" },
            "kind": { "type": "string", "enum": ["mysql", "postgres", "sqlserver"] },
            "host": { "type": "string" },
            "port": { "type": "integer", "minimum": 1, "maximum": 65535 },
            "user": { "type": "string" },
            "engine": { "type": "string", "enum": ["mysql", "mariadb"], "description": "For kind mysql: which server it runs." },
            "windows_auth": { "type": "boolean", "description": "SQL Server: sign in as the Windows user." },
            "trust_server_certificate": { "type": "boolean" },
            "read_only": { "type": "boolean" }
        }),
        &["name", "kind", "host", "port"],
    )
}

/// A connection as the AI app describes it — never with a password (or an
/// SSH tunnel, which would mean a key file or a password).
pub(super) fn connection_request(call: &Call<'_>) -> Result<ConnectionRequest, AppError> {
    let request = json!({
        "name": string_arg(call, "name")?,
        "kind": super::choice::<String>(call, "kind", &["mysql", "postgres", "sqlserver"])?,
        "host": string_arg(call, "host")?,
        "port": super::port_arg(call)?,
        "user": optional_string(call, "user")?.unwrap_or(""),
        "engine": match optional_string(call, "engine")? {
            Some(_) => super::choice::<String>(call, "engine", &["mysql", "mariadb"])?,
            None => "mysql".to_string(),
        },
        "windowsAuth": optional_bool(call, "windows_auth")?,
        "trustServerCertificate": optional_bool(call, "trust_server_certificate")?,
        "readOnly": optional_bool(call, "read_only")?,
        "password": null,
        "savePassword": false,
        "ssh": null,
        "sshPassword": null,
    });
    serde_json::from_value(request).map_err(|err| AppError::InvalidArgument {
        name: "connection".to_string(),
        reason: err.to_string(),
    })
}

pub const ADD_DB_CONNECTION: ToolDef = ToolDef {
    name: "add_db_connection",
    title: "Save a database connection",
    description: "Saves a connection to a MySQL/MariaDB, PostgreSQL or SQL Server server, \
                  without a password (the user, or set_db_connection_password at Full access, \
                  adds one). Answers with every saved connection.",
    meta: ToolMeta::manage(),
    job: JobKind::Quick,
    input_schema: new_connection_schema,
    run: add_db_connection,
    summary: None,
};

pub const TEST_DB_CONNECTION: ToolDef = ToolDef {
    name: "test_db_connection",
    title: "Test a database connection",
    description: "Tries to reach a server with these details, without a password - so it \
                  proves a host and port answer, and signs in where no password is needed \
                  (SQL Server Windows sign-in, a local trust login). Answers with the server's \
                  version or why it failed.",
    meta: ToolMeta::manage().idempotent(),
    job: JobKind::Long,
    input_schema: new_connection_schema,
    run: test_db_connection,
    summary: None,
};

fn add_db_connection(call: &Call<'_>) -> Result<Value, AppError> {
    let connections =
        connections::add_connection(call.ctx, connection_request(call)?, call.actor.clone())?;
    Ok(json!({ "connections": to_value(connections)? }))
}

fn test_db_connection(call: &Call<'_>) -> Result<Value, AppError> {
    let reached = connections::test(&connection_request(call)?)?;
    Ok(json!({ "reached": reached }))
}

/// Everything here, for the registry.
pub const TOOLS: &[ToolDef] = &[
    START_SERVICE,
    STOP_SERVICE,
    RESTART_SERVICE,
    FORCE_STOP_SERVICE,
    START_DEV_SERVER,
    STOP_DEV_SERVER,
    STOP_ALL_DEV_SERVERS,
    INSTALL_DEV_DEPENDENCIES,
    FREE_PORT,
    SET_ACTIVE_VERSION,
    INSTALL_VERSION,
    SET_PROJECT_PHP_VERSION,
    SET_PROJECT_NODE_VERSION,
    SET_PROJECT_FRAMEWORK,
    CREATE_PROJECT,
    LINK_PROJECT,
    UNLINK_PROJECT,
    SYNC_HOSTS,
    SHARE_PROJECT,
    STOP_SHARING,
    SET_PHP_EXTENSION,
    INSTALL_PHP_EXTENSION,
    ENABLE_PHP_PATH,
    DISABLE_PHP_PATH,
    CREATE_DATABASE,
    CREATE_POSTGRES_ROLE,
    SWITCH_DB_PROFILE,
    USE_LOCAL_DB_PROFILE,
    ADD_DB_PROFILE,
    USE_DB_CONNECTION,
    ADD_DB_CONNECTION,
    TEST_DB_CONNECTION,
];

#[cfg(test)]
mod tests {
    use super::*;

    /// How a detected datadir is matched with the one the AI app sent.
    #[test]
    fn a_folder_matches_however_it_is_spelled() {
        assert!(same_folder(
            r"C:\laragon\data\mysql-8",
            "c:/Laragon/data/mysql-8/"
        ));
        assert!(!same_folder(
            r"C:\laragon\data\mysql-8",
            r"C:\laragon\data\mysql-8.4"
        ));
        assert!(!same_folder(
            r"D:\laragon\data\mysql-8",
            r"C:\laragon\data\mysql-8"
        ));
    }
}
