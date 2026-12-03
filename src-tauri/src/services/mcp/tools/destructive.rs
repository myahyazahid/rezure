//! The destructive tools (TahapMCP-10): drop, delete, remove, recreate.
//! Callable from Manage ("Auto (safe)" on the MCP page) with the user's approval
//! for each call (TahapMCP-09), straight away at Full access.
//!
//! Each has a `summary`: what the call would take away, read from the real
//! state through read functions — the database's size and table count, the
//! folder's size and whether it holds Git history, the projects still on a
//! PHP version — so the user approves (or not) knowing what's at stake.

use serde_json::{json, Value};

use super::{object, string_arg, to_value, Call, JobKind, ToolDef};
use crate::db::projects::ProjectKind;
use crate::services::mcp::access::ToolMeta;
use crate::services::mcp::approval::ApprovalSummary;
use crate::services::mcp::status;
use crate::services::runtime::Runtime;
use crate::services::{
    connections, database, db_profiles, mssql_localdb, php, postgres_roles, projects,
};
use crate::utils::error::AppError;

// --------------------------------------------------------------- database

pub const DROP_DATABASE: ToolDef = ToolDef {
    name: "drop_database",
    title: "Drop a database",
    description: "Deletes a database, its tables and data, on the server the Databases page \
                  points at (Rezure's own; a remote server is refused). There's no undo - \
                  export_database first if it might be needed. At the Auto (safe) level the user \
                  approves each call.",
    meta: ToolMeta::destructive(),
    job: JobKind::Quick,
    input_schema: database_schema,
    run: drop_database,
    summary: Some(drop_database_summary),
};

pub(super) fn database_schema() -> Value {
    object(
        json!({ "database": { "type": "string", "description": "The database's name (database_info)." } }),
        &["database"],
    )
}

fn drop_database(call: &Call<'_>) -> Result<Value, AppError> {
    let name = string_arg(call, "database")?;
    database::delete(call.ctx, name, call.actor.clone())?;
    Ok(json!({ "dropped": name }))
}

fn drop_database_summary(call: &Call<'_>) -> Result<ApprovalSummary, AppError> {
    let name = string_arg(call, "database")?;
    let databases = database::list_databases()?;
    let found =
        databases
            .iter()
            .find(|db| db.name == name)
            .ok_or_else(|| AppError::InvalidChoice {
                what: "database".to_string(),
                value: name.to_string(),
                available: databases.iter().map(|db| db.name.clone()).collect(),
            })?;
    let mut impact = format!(
        "{} in {} tables, gone for good.",
        projects::human_bytes(found.size_bytes),
        found.table_count
    );
    if let Some(project) = &found.used_by {
        impact.push_str(&format!(" It looks like {project}'s database."));
    }
    Ok(ApprovalSummary {
        action: format!("Drop database {name}"),
        impact: Some(impact),
    })
}

// ---------------------------------------------------------------- project

pub const DELETE_PROJECT: ToolDef = ToolDef {
    name: "delete_project",
    title: "Delete a project",
    description: "Deletes a project in Rezure's www folder: its dev server stopped, its folder \
                  moved to the Recycle Bin, its vhost, history and pins removed. A linked \
                  project is refused - use unlink_project, which keeps the files. At the Auto \
                  (safe) level the user approves each call.",
    meta: ToolMeta::destructive(),
    job: JobKind::Long,
    input_schema: project_schema,
    run: delete_project,
    summary: Some(delete_project_summary),
};

fn project_schema() -> Value {
    object(
        json!({ "project": { "type": "string", "description": "The project's id, name, domain or folder (see list_projects)." } }),
        &["project"],
    )
}

fn delete_project(call: &Call<'_>) -> Result<Value, AppError> {
    let project = projects::resolve(call.ctx, string_arg(call, "project")?)?;
    projects::delete(call.ctx, &project.id, call.actor.clone())?;
    Ok(json!({ "deleted": project.id, "folder": project.path, "movedTo": "the Recycle Bin" }))
}

fn delete_project_summary(call: &Call<'_>) -> Result<ApprovalSummary, AppError> {
    let project = projects::resolve(call.ctx, string_arg(call, "project")?)?;
    if project.kind == ProjectKind::Linked {
        // `delete` refuses it: nothing to ask about.
        return Err(AppError::InvalidArgument {
            name: "project".to_string(),
            reason: format!(
                "{} is a linked folder, not one of Rezure's - unlink_project stops serving it \
                 and keeps its files",
                project.id
            ),
        });
    }
    let footprint = projects::footprint(call.ctx, &project.id)?;
    Ok(ApprovalSummary {
        action: format!("Delete project {} ({})", project.id, footprint.path),
        impact: Some(format!(
            "{} - moved to the Recycle Bin, with its site, history and settings in Rezure.",
            footprint.describe()
        )),
    })
}

// ------------------------------------------------------------- postgres

pub const DROP_POSTGRES_ROLE: ToolDef = ToolDef {
    name: "drop_postgres_role",
    title: "Drop a PostgreSQL user",
    description: "Deletes a role from Rezure's PostgreSQL. A role that still owns databases is \
                  refused by PostgreSQL. At the Auto (safe) level the user approves each call.",
    meta: ToolMeta::destructive(),
    job: JobKind::Quick,
    input_schema: role_schema,
    run: drop_postgres_role,
    summary: Some(drop_postgres_role_summary),
};

pub(super) fn role_schema() -> Value {
    object(
        json!({ "role": { "type": "string", "description": "The role's name." } }),
        &["role"],
    )
}

fn drop_postgres_role(call: &Call<'_>) -> Result<Value, AppError> {
    let roles = postgres_roles::drop_role(call.ctx, string_arg(call, "role")?, call.actor.clone())?;
    Ok(json!({ "roles": to_value(roles)? }))
}

fn drop_postgres_role_summary(call: &Call<'_>) -> Result<ApprovalSummary, AppError> {
    let name = string_arg(call, "role")?;
    let roles = postgres_roles::list()?;
    let role =
        roles
            .iter()
            .find(|role| role.name == name)
            .ok_or_else(|| AppError::InvalidChoice {
                what: "PostgreSQL role".to_string(),
                value: name.to_string(),
                available: roles.iter().map(|role| role.name.clone()).collect(),
            })?;
    let impact = if role.owned_databases.is_empty() {
        format!(
            "It owns no databases.{}",
            if role.can_login {
                " Anything signing in as it stops working."
            } else {
                ""
            }
        )
    } else {
        format!(
            "It owns {} - PostgreSQL refuses to drop it until those are dropped or given to \
             another role.",
            role.owned_databases.join(", ")
        )
    };
    Ok(ApprovalSummary {
        action: format!("Drop PostgreSQL role {name}"),
        impact: Some(impact),
    })
}

// ---------------------------------------------------------------- version

pub const REMOVE_VERSION: ToolDef = ToolDef {
    name: "remove_version",
    title: "Remove a version",
    description: "Removes an installed PHP version from disk. Only PHP can be removed (Rezure \
                  can't remove Node.js, PostgreSQL, MariaDB or Composer versions, not even from \
                  its window). At the Auto (safe) level the user approves each call.",
    meta: ToolMeta::destructive(),
    job: JobKind::Quick,
    input_schema: remove_version_schema,
    run: remove_version,
    summary: Some(remove_version_summary),
};

fn remove_version_schema() -> Value {
    object(
        json!({
            "runtime": { "type": "string", "enum": ["php"] },
            "version": { "type": "string" }
        }),
        &["runtime", "version"],
    )
}

/// The version argument, for PHP only: anything else is refused, saying
/// why.
fn php_version<'a>(call: &'a Call<'_>) -> Result<&'a str, AppError> {
    let runtime = string_arg(call, "runtime")?.to_lowercase();
    if runtime != "php" {
        return Err(AppError::InvalidArgument {
            name: "runtime".to_string(),
            reason: format!(
                "only PHP versions can be removed - Rezure has no way to remove a {runtime} \
                 version, not even from its own window"
            ),
        });
    }
    string_arg(call, "version")
}

fn remove_version(call: &Call<'_>) -> Result<Value, AppError> {
    let versions = php::remove_version(call.ctx, php_version(call)?, call.actor.clone())?;
    Ok(json!({ "phpVersions": to_value(versions)? }))
}

fn remove_version_summary(call: &Call<'_>) -> Result<ApprovalSummary, AppError> {
    let version = Runtime::Php.resolve_installed(php_version(call)?)?;
    let pinned: Vec<String> = projects::list(call.ctx)?
        .into_iter()
        .filter(|project| project.php_version.as_deref() == Some(version.as_str()))
        .map(|project| project.id)
        .collect();
    let mut impact = Vec::new();
    if php::active_id() == version {
        impact.push("It's the active PHP version.".to_string());
    }
    if pinned.is_empty() {
        impact.push("No project is pinned to it.".to_string());
    } else {
        impact.push(format!("Projects pinned to it: {}.", pinned.join(", ")));
    }
    Ok(ApprovalSummary {
        action: format!("Remove PHP {version} from disk"),
        impact: Some(impact.join(" ")),
    })
}

// ------------------------------------------------ profiles and connections

pub const REMOVE_DB_PROFILE: ToolDef = ToolDef {
    name: "remove_db_profile",
    title: "Remove a database profile",
    description: "Forgets a database profile. Its data folder is left untouched on disk. At the \
                  Auto (safe) level the user approves each call.",
    meta: ToolMeta::destructive(),
    job: JobKind::Quick,
    input_schema: super::manage::profile_schema,
    run: remove_db_profile,
    summary: Some(remove_db_profile_summary),
};

fn remove_db_profile(call: &Call<'_>) -> Result<Value, AppError> {
    let profiles =
        db_profiles::remove_profile(call.ctx, string_arg(call, "profile")?, call.actor.clone())?;
    Ok(json!({ "profiles": to_value(profiles)? }))
}

fn remove_db_profile_summary(call: &Call<'_>) -> Result<ApprovalSummary, AppError> {
    let profile = db_profiles::resolve(string_arg(call, "profile")?)?;
    let active = db_profiles::active().is_some_and(|active| active.id == profile.id);
    Ok(ApprovalSummary {
        action: format!("Remove database profile {}", profile.name),
        impact: Some(format!(
            "{} {} data in {} stays on disk; only Rezure's profile for it goes.{}",
            profile.engine.label(),
            profile.version,
            profile.datadir_path,
            if active {
                " It's the active profile."
            } else {
                ""
            }
        )),
    })
}

pub const REMOVE_DB_CONNECTION: ToolDef = ToolDef {
    name: "remove_db_connection",
    title: "Remove a database connection",
    description: "Forgets a saved database connection and its saved passwords. Nothing on the \
                  server changes. At the Auto (safe) level the user approves each call.",
    meta: ToolMeta::destructive(),
    job: JobKind::Quick,
    input_schema: super::manage::connection_schema,
    run: remove_db_connection,
    summary: Some(remove_db_connection_summary),
};

fn remove_db_connection(call: &Call<'_>) -> Result<Value, AppError> {
    let connection = connections::resolve(string_arg(call, "connection")?)?;
    let left = connections::remove_connection(call.ctx, &connection.id, call.actor.clone())?;
    Ok(json!({ "connections": to_value(left)? }))
}

fn remove_db_connection_summary(call: &Call<'_>) -> Result<ApprovalSummary, AppError> {
    let connection = connections::resolve(string_arg(call, "connection")?)?;
    Ok(ApprovalSummary {
        action: format!("Remove the saved connection {}", connection.name),
        impact: Some(format!(
            "{}@{}:{} - its saved passwords are forgotten. Nothing on the server changes.",
            connection.user, connection.host, connection.port
        )),
    })
}

// ----------------------------------------------------------------- LocalDB

pub const RECREATE_LOCALDB_INSTANCE: ToolDef = ToolDef {
    name: "recreate_localdb_instance",
    title: "Recreate the LocalDB instance",
    description: "Deletes Rezure's SQL Server LocalDB instance and creates it afresh - for an \
                  instance that won't start. Its databases are detached (their files stay, but \
                  must be attached again). At the Auto (safe) level the user approves each call.",
    meta: ToolMeta::destructive(),
    job: JobKind::Long,
    input_schema: super::no_arguments,
    run: recreate_localdb_instance,
    summary: Some(recreate_localdb_summary),
};

pub const SWITCH_LOCALDB_RELEASE: ToolDef = ToolDef {
    name: "switch_localdb_release",
    title: "Move LocalDB to another release",
    description: "Recreates Rezure's SQL Server LocalDB instance on another installed release \
                  (2025, 2022, 2019, 2017 - see list_available_versions). Its databases are detached, \
                  and ones from a newer release can't be attached to an older one. At the Auto \
                  (safe) level the user approves each call.",
    meta: ToolMeta::destructive(),
    job: JobKind::Long,
    input_schema: release_schema,
    run: switch_localdb_release,
    summary: Some(switch_localdb_summary),
};

fn release_schema() -> Value {
    object(
        json!({ "release": { "type": "string", "description": "The release's id from list_available_versions (localdb)." } }),
        &["release"],
    )
}

fn recreate_localdb_instance(call: &Call<'_>) -> Result<Value, AppError> {
    let info = mssql_localdb::recreate_instance(call.ctx, call.actor.clone())?;
    to_value(status::service_answer(call.ctx, info))
}

fn switch_localdb_release(call: &Call<'_>) -> Result<Value, AppError> {
    let info =
        mssql_localdb::switch_release(call.ctx, string_arg(call, "release")?, call.actor.clone())?;
    to_value(status::service_answer(call.ctx, info))
}

/// Which databases replacing the instance would detach, in words. LocalDB
/// not running is no reason not to ask: the user is told it couldn't be
/// read.
fn detached() -> String {
    match database::localdb_databases() {
        Ok(databases) if databases.is_empty() => "It has no databases of its own.".to_string(),
        Ok(databases) => format!(
            "Detaches {}: their files stay, but they have to be attached again.",
            databases
                .iter()
                .map(|db| format!("{} ({})", db.name, projects::human_bytes(db.size_bytes)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Err(err) => format!(
            "Couldn't read which databases it has ({err}): any it has are detached, their \
             files kept."
        ),
    }
}

fn recreate_localdb_summary(_call: &Call<'_>) -> Result<ApprovalSummary, AppError> {
    Ok(ApprovalSummary {
        action: "Delete and recreate Rezure's SQL Server LocalDB instance".to_string(),
        impact: Some(detached()),
    })
}

fn switch_localdb_summary(call: &Call<'_>) -> Result<ApprovalSummary, AppError> {
    let release = string_arg(call, "release")?;
    Ok(ApprovalSummary {
        action: format!("Move Rezure's SQL Server LocalDB instance to {release}"),
        impact: Some(format!(
            "{} Databases from a newer release can't be attached to an older one.",
            detached()
        )),
    })
}

/// Everything here, for the registry's tests.
pub const TOOLS: &[ToolDef] = &[
    DROP_DATABASE,
    DELETE_PROJECT,
    DROP_POSTGRES_ROLE,
    REMOVE_VERSION,
    REMOVE_DB_PROFILE,
    REMOVE_DB_CONNECTION,
    RECREATE_LOCALDB_INSTANCE,
    SWITCH_LOCALDB_RELEASE,
];
