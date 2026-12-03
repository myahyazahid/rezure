//! The Level 1 tools (TahapMCP-08): read Rezure's state, change nothing.
//!
//! Each calls read functions only — never `refresh_and_list` or anything
//! else that syncs, reloads or writes (the v3.9 target rule 2) — and shapes
//! the answer for an AI app: the fields that help it reason, not every
//! field a page of Rezure's UI shows.

use serde_json::{json, Map, Value};

use super::{optional_string, optional_u64, project_arg, string_arg, to_value, Call};
use crate::services::mcp::status;
use crate::services::ports::HolderKind;
use crate::services::{
    binaries, ca_bundle, composer_catalog, connections, database, db_profiles, dev_servers, doctor,
    frameworks, localdb_health, logs, mariadb_catalog, msi, node_catalog, php, php_catalog,
    php_ext_toggle, php_path, ports, postgres_catalog, projects, redis, scaffold,
};
use crate::utils::error::AppError;

/// The most lines `read_log` returns, and how many by default.
pub const MAX_LOG_LINES: u64 = 300;
pub const DEFAULT_LOG_LINES: u64 = 100;

/// The runtimes `list_available_versions` knows.
pub const RUNTIMES: &[&str] = &[
    "php", "mariadb", "node", "postgres", "composer", "localdb", "redis",
];

pub fn get_status(call: &Call<'_>) -> Result<Value, AppError> {
    to_value(status::summary(call.ctx, call.jobs, call.ctx.mcp.current()))
}

pub fn list_projects(call: &Call<'_>) -> Result<Value, AppError> {
    let projects: Vec<Value> = projects::list(call.ctx)?
        .into_iter()
        .map(|project| {
            json!({
                "id": project.id,
                "name": project.name,
                "url": format!("http://{}", project.domain),
                "domain": project.domain,
                "path": project.path,
                "docroot": project.docroot,
                "framework": project.stack,
                "frameworkId": project.framework,
                "serve": project.serve,
                "devServerPort": project.dev_port,
                "linked": project.kind == crate::db::projects::ProjectKind::Linked,
                "missing": project.missing,
                "domainInvalid": project.domain_invalid,
                "hasHostsEntry": project.has_hosts_entry,
                "pinnedPhpVersion": project.php_version,
                "pinnedNodeVersion": project.node_version,
                // What it's built on and needs (PHP/Node from composer.json
                // and package.json), against what serves it.
                "stack": project.stack_info,
            })
        })
        .collect();
    Ok(json!({ "projects": projects }))
}

pub fn diagnose_project(call: &Call<'_>) -> Result<Value, AppError> {
    let project = project_arg(call)?;
    let diagnosis = doctor::check_project(call.ctx, &project.id)?;
    Ok(json!({ "project": project.id, "diagnosis": to_value(diagnosis)? }))
}

pub fn run_doctor(call: &Call<'_>) -> Result<Value, AppError> {
    to_value(doctor::machine(call.ctx))
}

pub fn list_php_versions(_call: &Call<'_>) -> Result<Value, AppError> {
    let versions: Vec<Value> = php::list()
        .into_iter()
        .filter(|version| version.installed)
        .map(|version| {
            let extensions = match php_ext_toggle::status_for(&version.version) {
                Ok(all) => {
                    let ids = |on: bool| -> Vec<String> {
                        all.iter()
                            .filter(|ext| ext.available && ext.enabled == on)
                            .map(|ext| ext.id.clone())
                            .collect()
                    };
                    json!({ "enabled": ids(true), "disabled": ids(false) })
                }
                Err(err) => json!({ "error": err.to_string() }),
            };
            json!({
                "version": version.version,
                "active": version.active,
                "managedByRezure": version.managed,
                "path": version.path,
                "bundledExtensions": extensions,
            })
        })
        .collect();
    Ok(json!({
        "versions": versions,
        "pathLink": or_error(php_path::status()),
        "caBundle": or_error(ca_bundle::status()),
        "note": "Whether PHP can verify HTTPS right now is in run_doctor (tls).",
    }))
}

pub fn list_available_versions(call: &Call<'_>) -> Result<Value, AppError> {
    let wanted: Vec<&str> = match optional_string(call, "runtime")? {
        Some(runtime) => {
            let runtime = runtime.to_lowercase();
            match RUNTIMES.iter().find(|known| **known == runtime) {
                Some(known) => vec![*known],
                None => {
                    return Err(AppError::InvalidChoice {
                        what: "runtime".to_string(),
                        value: runtime,
                        available: RUNTIMES.iter().map(|r| r.to_string()).collect(),
                    })
                }
            }
        }
        None => RUNTIMES.to_vec(),
    };
    let runtime = tokio::runtime::Handle::try_current()
        .map_err(|err| AppError::Io(format!("no async runtime to fetch the catalogs on: {err}")))?;
    let mut out = Map::new();
    for name in wanted {
        let releases = match name {
            "php" => runtime
                .block_on(php_catalog::list(false))
                .and_then(to_value),
            "mariadb" => runtime
                .block_on(mariadb_catalog::list(false))
                .and_then(to_value),
            "node" => runtime
                .block_on(node_catalog::list(false))
                .and_then(to_value),
            "composer" => runtime
                .block_on(composer_catalog::list(false))
                .and_then(to_value),
            "postgres" => to_value(postgres_catalog::list()),
            "redis" => to_value(redis_releases()),
            _ => to_value(msi::localdb_releases()),
        };
        out.insert(
            name.to_string(),
            match releases {
                Ok(list) => compact_releases(list),
                Err(err) => json!({ "error": err.to_string() }),
            },
        );
    }
    Ok(Value::Object(out))
}

/// Redis's one pinned build, in the shape the other catalogs list theirs.
fn redis_releases() -> Vec<Value> {
    binaries::find(redis::SERVICE_ID)
        .map(|pkg| {
            vec![json!({
                "id": pkg.id,
                "version": pkg.version,
                "latest": true,
                "installed": binaries::is_installed(pkg),
            })]
        })
        .unwrap_or_default()
}

/// A catalog's releases with what helps choose one, without download URLs
/// and checksums.
pub(super) fn compact_releases(list: Value) -> Value {
    const KEPT: &[&str] = &[
        "id",
        "version",
        "branch",
        "major",
        "release",
        "lts",
        "released",
        "latest",
        "installed",
        "active",
    ];
    match list {
        Value::Array(items) => Value::Array(
            items
                .into_iter()
                .map(|item| match item {
                    Value::Object(fields) => Value::Object(
                        fields
                            .into_iter()
                            .filter(|(key, value)| KEPT.contains(&key.as_str()) && !value.is_null())
                            .collect(),
                    ),
                    other => other,
                })
                .collect(),
        ),
        other => other,
    }
}

pub fn list_db_profiles(_call: &Call<'_>) -> Result<Value, AppError> {
    Ok(json!({
        "profiles": to_value(db_profiles::list())?,
        "active": db_profiles::active().map(|profile| profile.id),
        // Laragon's and XAMPP's data folders found in their usual places.
        // Elsewhere (Laragon on D:\, say), use inspect_db_dir.
        "detected": to_value(db_profiles::detect())?,
    }))
}

pub fn inspect_db_dir(call: &Call<'_>) -> Result<Value, AppError> {
    to_value(db_profiles::inspect_dir(string_arg(call, "path")?)?)
}

pub fn database_info(_call: &Call<'_>) -> Result<Value, AppError> {
    let databases = match database::list_databases() {
        Ok(list) => json!(list),
        Err(err) => json!({ "error": err.to_string() }),
    };
    Ok(json!({
        "server": to_value(database::server_info())?,
        "databases": databases,
    }))
}

pub fn localdb_health(_call: &Call<'_>) -> Result<Value, AppError> {
    to_value(localdb_health::check())
}

pub fn port_holder(call: &Call<'_>) -> Result<Value, AppError> {
    let port = super::port_arg(call)?;
    Ok(match ports::holder(port) {
        None => json!({ "port": port, "free": true }),
        Some(holder) => {
            let rezure_may_free = holder.kind == HolderKind::Rezure;
            json!({
                "port": port,
                "free": false,
                "holder": to_value(&holder)?,
                // Only a leftover of Rezure's own may be stopped by Rezure
                // for an AI app (free_port). Anything else is the user's.
                "rezureMayFreeIt": rezure_may_free,
                // How the user stops it, when it isn't Rezure's.
                "advice": ports::advice_for(&holder),
            })
        }
    })
}

pub fn list_db_connections(_call: &Call<'_>) -> Result<Value, AppError> {
    // Passwords live in Credential Manager and aren't part of a connection;
    // `hasPassword` says only whether one is known.
    Ok(json!({ "connections": to_value(connections::list())? }))
}

pub fn list_project_templates(_call: &Call<'_>) -> Result<Value, AppError> {
    let frameworks: Vec<Value> = frameworks::registry()
        .catalog()
        .frameworks
        .into_iter()
        .map(|framework| {
            json!({
                "id": framework.id,
                "label": framework.label,
                "serve": framework.serve,
                "category": framework.category,
            })
        })
        .collect();
    Ok(json!({
        "templates": to_value(scaffold::TEMPLATES)?,
        "frameworks": frameworks,
    }))
}

pub fn read_log(call: &Call<'_>) -> Result<Value, AppError> {
    let lines = optional_u64(call, "lines")?
        .unwrap_or(DEFAULT_LOG_LINES)
        .clamp(1, MAX_LOG_LINES) as usize;
    let at_least = match optional_string(call, "level")? {
        None => None,
        Some(level) => Some(match level.to_lowercase().as_str() {
            "info" => 0,
            "warn" | "warning" => 1,
            "error" => 2,
            other => {
                return Err(AppError::InvalidChoice {
                    what: "level".to_string(),
                    value: other.to_string(),
                    available: vec!["info".into(), "warn".into(), "error".into()],
                })
            }
        }),
    };
    let source = match optional_string(call, "source")? {
        Some(source) => logs::resolve_source(call.ctx, source)?,
        None => {
            // A project's log is its dev server's output.
            let project = match optional_string(call, "project")? {
                Some(_) => project_arg(call)?,
                None if !call.roots.is_empty() => project_arg(call)?,
                None => return Err(needs_source(call)),
            };
            logs::resolve_source(call.ctx, &dev_servers::service_id(&project.id))?
        }
    };
    // Filtering by level reads the whole buffer, so the lines asked for are
    // the last that pass.
    let read = if at_least.is_some() {
        logs::CAPACITY
    } else {
        lines
    };
    let all = logs::backlog(call.ctx, Some(&source.id), read)?;
    let passing: Vec<Value> = all
        .into_iter()
        .filter(|line| at_least.is_none_or(|min| rank(line.level) >= min))
        .map(|line| {
            json!({
                "at": line.at,
                "level": line.level,
                "stream": line.stream,
                "text": line.text,
            })
        })
        .collect();
    let skip = passing.len().saturating_sub(lines);
    Ok(json!({
        "source": source.id,
        "name": source.name,
        "lines": passing[skip..],
    }))
}

fn rank(level: logs::Level) -> u8 {
    match level {
        logs::Level::Info => 0,
        logs::Level::Warn => 1,
        logs::Level::Error => 2,
    }
}

/// `read_log` with neither a source nor a project: which there are.
fn needs_source(call: &Call<'_>) -> AppError {
    let sources: Vec<String> = logs::sources(call.ctx)
        .into_iter()
        .map(|source| source.id)
        .collect();
    AppError::InvalidArgument {
        name: "source".to_string(),
        reason: format!(
            "say which log - pass source (one of: {}) or project for its dev server",
            sources.join(", ")
        ),
    }
}

/// A value, or `{ "error": … }` in its place: one part of an answer that
/// couldn't be read doesn't sink the rest.
fn or_error<T: serde::Serialize>(result: Result<T, AppError>) -> Value {
    match result.and_then(to_value) {
        Ok(value) => value,
        Err(err) => json!({ "error": err.to_string() }),
    }
}
