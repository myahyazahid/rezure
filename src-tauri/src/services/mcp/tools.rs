//! The tools Rezure offers over MCP, each a door like a command: take the
//! arguments, resolve them, call **one** action or read function in
//! `services/`, shape the result for the AI app (the v3.9 target rule 1 in
//! `docs/v3/rezure-app-v3.9-phases-tasks.md`). A tool takes no `ops_lock`
//! key, records no activity, and touches no file or process itself — the
//! function it calls does all of that.
//!
//! Every tool is one [`ToolDef`] in [`REGISTRY`], with its place in the
//! access levels ([`ToolMeta`]). `server` lists and checks them from that
//! one table. A tool that may outlast a call is marked with a [`JobKind`]
//! and runs as a job (`jobs`). The read tools are in [`read`]
//! (TahapMCP-08); the Manage ones in [`manage`], the destructive ones (with
//! their approval summaries) in [`destructive`] and the Full-access ones in
//! [`data_out`] (TahapMCP-10).

use std::future::Future;

use serde::de::DeserializeOwned;
use serde_json::{json, Map, Value};

use super::access::ToolMeta;
use super::approval::ApprovalSummary;
use super::jobs::{JobKind, Jobs};
use super::roots;
use crate::db::projects::ProjectInfo;
use crate::services::activity::Actor;
use crate::services::ctx::Ctx;
use crate::services::{projects, settings};
use crate::utils::error::AppError;

pub mod data_out;
pub mod destructive;
pub mod manage;
pub mod read;

/// What a tool's [`ToolDef::run`] is handed.
pub struct Call<'a> {
    pub ctx: &'a Ctx,
    /// `Actor::Mcp` with the AI app's name, for the action function.
    pub actor: Actor,
    pub args: &'a Map<String, Value>,
    /// The connection it came over, for what's kept per session (jobs).
    pub session: &'a str,
    /// The server's jobs.
    pub jobs: &'a Jobs,
    /// The AI app's workspace folders, when the tool takes a `project`, the
    /// call left it out, and the app could say ([`roots`]). Empty
    /// otherwise.
    pub roots: &'a [String],
}

/// What a tool needing approval gives to say what a call would do (see
/// [`ToolDef::summary`]).
pub type SummaryFn = fn(&Call<'_>) -> Result<ApprovalSummary, AppError>;

/// One tool.
#[derive(Clone, Copy)]
pub struct ToolDef {
    pub name: &'static str,
    /// Shown by AI apps that display a human name.
    pub title: &'static str,
    /// What the AI app reads to decide when to call it — the most important
    /// text here: be specific about what it returns and when it helps.
    pub description: &'static str,
    pub meta: ToolMeta,
    /// Whether it may outlast a call (then it runs as a job), and whether
    /// it can be stopped part-way.
    pub job: JobKind,
    /// The JSON Schema of its arguments. A `project` property here is what
    /// makes the server ask the AI app for its roots when it's left out.
    pub input_schema: fn() -> Value,
    /// Runs it, off the async runtime (actions block). The value becomes
    /// the tool's structured result, after `redact`.
    pub run: fn(&Call<'_>) -> Result<Value, AppError>,
    /// For a tool that needs the user's approval below some level: what
    /// the call would do and what it costs, read from the state it would
    /// change (`approval`). Runs off the async runtime, before asking; an
    /// error (the database doesn't exist) answers the call without asking.
    /// `None` for every other tool.
    pub summary: Option<SummaryFn>,
}

impl ToolDef {
    /// Whether it takes a `project` argument.
    pub fn takes_project(&self) -> bool {
        (self.input_schema)()["properties"].get("project").is_some()
    }
}

/// Every tool Rezure offers.
///
/// The first four stay where they are: tests take the job tools by index.
pub static REGISTRY: &[ToolDef] = &[
    ToolDef {
        name: "storage_paths",
        title: "Rezure folders",
        description: "Where Rezure keeps things on this machine: the projects folder (www), \
                      downloaded binaries, the PHP drop-in folder and database exports. Use it \
                      instead of guessing paths - Rezure isn't Laragon or XAMPP and doesn't use \
                      C:\\laragon or C:\\xampp.",
        meta: ToolMeta::read(),
        job: JobKind::Quick,
        input_schema: no_arguments,
        run: storage_paths,
        summary: None,
    },
    ToolDef {
        name: "get_job",
        title: "Job status",
        description: "Where a long task you started is: running (with its progress), succeeded \
                      (with its result), failed, cancelled, or interrupted_by_user (the user \
                      stopped it in Rezure, or did something else with what it was working on - \
                      userAction says what; ask them before starting it again). A tool that \
                      takes long answers with a jobId instead of its result; pass it here.",
        meta: ToolMeta::read(),
        job: JobKind::Quick,
        input_schema: job_id_argument,
        run: get_job,
        summary: None,
    },
    ToolDef {
        name: "list_jobs",
        title: "Jobs",
        description: "The long tasks this session started, oldest first, with each one's \
                      status. Finished ones are kept for 30 minutes.",
        meta: ToolMeta::read(),
        job: JobKind::Quick,
        input_schema: no_arguments,
        run: list_jobs,
        summary: None,
    },
    ToolDef {
        name: "cancel_job",
        title: "Cancel a job",
        description: "Stops a long task that can be stopped part-way (a download, an export), \
                      leaving nothing half done. Returns the job; check get_job until it reads \
                      cancelled.",
        meta: ToolMeta::manage(),
        job: JobKind::Quick,
        input_schema: job_id_argument,
        run: cancel_job,
        summary: None,
    },
    ToolDef {
        name: "get_status",
        title: "Rezure status",
        description: "Start here before troubleshooting. What's going on in Rezure right now: \
                      each service (nginx, php, mariadb/mysql, postgres, sqlserver, mailpit, redis...) \
                      with its status, version, port and who is operating it at the moment; the \
                      active PHP, Node, Composer and PostgreSQL versions; the active database \
                      profile; running dev servers; shared projects; running MCP jobs; and notes \
                      on what the services' states mean for the projects. The MySQL/MariaDB \
                      server's id is mariadb whichever engine it runs: `engine` says which. The \
                      same as the rezure://status resource.",
        meta: ToolMeta::read().idempotent(),
        job: JobKind::Quick,
        input_schema: no_arguments,
        run: read::get_status,
        summary: None,
    },
    ToolDef {
        name: "list_projects",
        title: "Projects",
        description: "Every project Rezure serves: id, URL and domain, folder, docroot, \
                      framework, how it's served (php or a dev server proxy), its pinned PHP/Node \
                      versions, and its stack - the PHP and Node versions its composer.json and \
                      package.json ask for, against the version that serves it. Use the id or \
                      name as `project` in other tools.",
        meta: ToolMeta::read().idempotent(),
        job: JobKind::Quick,
        input_schema: no_arguments,
        run: read::list_projects,
        summary: None,
    },
    ToolDef {
        name: "diagnose_project",
        title: "Diagnose a project",
        description: "What one project needs that isn't there: PHP extensions its composer.json \
                      requires that the active PHP lacks, and whether its .env's mail, SQL \
                      Server and PostgreSQL settings point at a Rezure service that's installed \
                      and running - with the steps to fix each. Extensions are checked against \
                      the active PHP: for a project pinned to another version \
                      (pinnedPhpVersion in list_projects), check that version's extensions in \
                      list_php_versions. `project` can be left out when your workspace folder \
                      is the project's.",
        meta: ToolMeta::read().idempotent(),
        job: JobKind::Quick,
        input_schema: project_argument,
        run: read::diagnose_project,
        summary: None,
    },
    ToolDef {
        name: "run_doctor",
        title: "Check this machine",
        description: "A whole-machine check: each service and who holds its ports, whether PHP \
                      can verify HTTPS, SQL Server LocalDB's health, Rezure's PHP on PATH, and \
                      the database profile - with findings in plain words. Use it when \
                      something doesn't start or a port is taken.",
        meta: ToolMeta::read().idempotent().open_world(),
        job: JobKind::Long,
        input_schema: no_arguments,
        run: read::run_doctor,
        summary: None,
    },
    ToolDef {
        name: "list_php_versions",
        title: "PHP versions",
        description: "The installed PHP versions, which is active, the bundled extensions on \
                      and off for each, whether Rezure's PHP is on PATH (and what it shadows), \
                      and the CA bundle PHP verifies HTTPS against.",
        meta: ToolMeta::read().idempotent(),
        job: JobKind::Quick,
        input_schema: no_arguments,
        run: read::list_php_versions,
        summary: None,
    },
    ToolDef {
        name: "list_available_versions",
        title: "Versions to install",
        description: "The versions Rezure can install, each marked installed or not and latest \
                      or not: PHP, MariaDB, Node.js, PostgreSQL, Composer, SQL Server LocalDB \
                      and Redis. \
                      Pass `runtime` for one; without it, all (slower: fetched from the \
                      projects' sites on first use, then cached).",
        meta: ToolMeta::read().idempotent().open_world(),
        job: JobKind::Long,
        input_schema: runtime_argument,
        run: read::list_available_versions,
        summary: None,
    },
    ToolDef {
        name: "list_db_profiles",
        title: "Database profiles",
        description: "The MySQL/MariaDB data folders Rezure can run its database server \
                      against (profiles), which one is active, and Laragon's or XAMPP's data \
                      folders found in their usual places. For a folder elsewhere, use \
                      inspect_db_dir.",
        meta: ToolMeta::read().idempotent(),
        job: JobKind::Quick,
        input_schema: no_arguments,
        run: read::list_db_profiles,
        summary: None,
    },
    ToolDef {
        name: "inspect_db_dir",
        title: "Inspect a MySQL folder",
        description: "For a MySQL/MariaDB installation folder the user names (for example \
                      D:\\laragon\\bin\\mysql\\mysql-8.0.30): the datadir and port its my.ini \
                      sets, the server version, and whether the datadir exists. Reads only \
                      my.ini/my.cnf in that folder or its bin, nothing else.",
        meta: ToolMeta::read().idempotent(),
        job: JobKind::Quick,
        input_schema: path_argument,
        run: read::inspect_db_dir,
        summary: None,
    },
    ToolDef {
        name: "database_info",
        title: "Database server",
        description: "The database server Rezure's Databases page points at (host, port, user, \
                      a DSN without the password, whether it's remote or read-only) and its \
                      databases with size, table count, collation and the project each seems \
                      to belong to.",
        meta: ToolMeta::read().idempotent(),
        job: JobKind::Quick,
        input_schema: no_arguments,
        run: read::database_info,
        summary: None,
    },
    ToolDef {
        name: "localdb_health",
        title: "SQL Server LocalDB health",
        description: "Whether SQL Server LocalDB can run on this disk. Some NVMe drives \
                      report sectors larger than SQL Server accepts, and sqlservr.exe then dies \
                      at startup (its error.log says so - read_log sqlserver/error.log). The \
                      verdict: supported; needsFix (Microsoft's registry fix, applied from \
                      Rezure with a UAC prompt, then a Windows restart); restartPending; \
                      fixIneffective (the fix can't reach this disk's driver - SQL Server LocalDB \
                      2019 may still start: install_version localdb 2019, then \
                      switch_localdb_release); unknown.",
        meta: ToolMeta::read().idempotent(),
        job: JobKind::Quick,
        input_schema: no_arguments,
        run: read::localdb_health,
        summary: None,
    },
    ToolDef {
        name: "port_holder",
        title: "Who holds a port",
        description: "Which process holds a port: its name, path and kind (rezure: a leftover \
                      of Rezure's own; foreign: another program; service: a Windows service; \
                      system: Windows itself, IIS for example), and whether Rezure may free it \
                      for you (only its own leftovers).",
        meta: ToolMeta::read().idempotent(),
        job: JobKind::Quick,
        input_schema: port_argument,
        run: read::port_holder,
        summary: None,
    },
    ToolDef {
        name: "list_db_connections",
        title: "Database connections",
        description: "The database connections saved in Rezure (MySQL/MariaDB, PostgreSQL, SQL \
                      Server): host, port, user, which is active, and whether a password is \
                      known. Passwords are never returned.",
        meta: ToolMeta::read().idempotent(),
        job: JobKind::Quick,
        input_schema: no_arguments,
        run: read::list_db_connections,
        summary: None,
    },
    ToolDef {
        name: "list_project_templates",
        title: "Project templates",
        description: "The templates a new project can be created from, and the frameworks a \
                      project can be served as.",
        meta: ToolMeta::read().idempotent(),
        job: JobKind::Quick,
        input_schema: no_arguments,
        run: read::list_project_templates,
        summary: None,
    },
    ToolDef {
        name: "read_log",
        title: "Read a log",
        description: "The last lines of a log Rezure keeps: a service's output (nginx, php, \
                      mariadb/mysql, postgres, mailpit, redis...), nginx/error.log, \
                      sqlserver/error.log, or a project's dev server (pass `project`). Each line \
                      has a level; pass `level` (warn or error) to see only those. Read logs \
                      here, not from disk.",
        meta: ToolMeta::read().idempotent(),
        job: JobKind::Quick,
        input_schema: log_arguments,
        run: read::read_log,
        summary: None,
    },
    // Manage (TahapMCP-10).
    manage::START_SERVICE,
    manage::STOP_SERVICE,
    manage::RESTART_SERVICE,
    manage::FORCE_STOP_SERVICE,
    manage::START_DEV_SERVER,
    manage::STOP_DEV_SERVER,
    manage::STOP_ALL_DEV_SERVERS,
    manage::INSTALL_DEV_DEPENDENCIES,
    manage::FREE_PORT,
    manage::SET_ACTIVE_VERSION,
    manage::INSTALL_VERSION,
    manage::SET_PROJECT_PHP_VERSION,
    manage::SET_PROJECT_NODE_VERSION,
    manage::SET_PROJECT_FRAMEWORK,
    manage::CREATE_PROJECT,
    manage::LINK_PROJECT,
    manage::UNLINK_PROJECT,
    manage::SYNC_HOSTS,
    manage::SHARE_PROJECT,
    manage::STOP_SHARING,
    manage::SET_PHP_EXTENSION,
    manage::INSTALL_PHP_EXTENSION,
    manage::ENABLE_PHP_PATH,
    manage::DISABLE_PHP_PATH,
    manage::CREATE_DATABASE,
    manage::CREATE_POSTGRES_ROLE,
    manage::SWITCH_DB_PROFILE,
    manage::USE_LOCAL_DB_PROFILE,
    manage::ADD_DB_PROFILE,
    manage::USE_DB_CONNECTION,
    manage::ADD_DB_CONNECTION,
    manage::TEST_DB_CONNECTION,
    // Destructive: approval at Manage (TahapMCP-09, 10).
    destructive::DROP_DATABASE,
    destructive::DELETE_PROJECT,
    destructive::DROP_POSTGRES_ROLE,
    destructive::REMOVE_VERSION,
    destructive::REMOVE_DB_PROFILE,
    destructive::REMOVE_DB_CONNECTION,
    destructive::RECREATE_LOCALDB_INSTANCE,
    destructive::SWITCH_LOCALDB_RELEASE,
    // Full access only (TahapMCP-10).
    data_out::EXPORT_DATABASE,
    data_out::IMPORT_SQL,
    data_out::SET_DB_CONNECTION_PASSWORD,
    data_out::SET_POSTGRES_ROLE_PASSWORD,
    data_out::SUBMIT_TICKET,
    data_out::UPDATE_SETTINGS,
];

/// The tool called `name`.
pub fn find(name: &str) -> Option<&'static ToolDef> {
    REGISTRY.iter().find(|tool| tool.name == name)
}

/// The schema of a tool that takes nothing.
pub(super) fn no_arguments() -> Value {
    json!({ "type": "object", "properties": {}, "additionalProperties": false })
}

/// The schema of a tool that takes a `job_id`.
fn job_id_argument() -> Value {
    json!({
        "type": "object",
        "properties": {
            "job_id": { "type": "string", "description": "The jobId a tool answered with." }
        },
        "required": ["job_id"],
        "additionalProperties": false,
    })
}

pub(super) const PROJECT_DESCRIPTION: &str = "The project's id, name, domain or folder (see \
     list_projects). Can be left out when your workspace folder is the project's.";

fn project_argument() -> Value {
    json!({
        "type": "object",
        "properties": {
            "project": { "type": "string", "description": PROJECT_DESCRIPTION }
        },
        "additionalProperties": false,
    })
}

fn runtime_argument() -> Value {
    json!({
        "type": "object",
        "properties": {
            "runtime": { "type": "string", "enum": read::RUNTIMES }
        },
        "additionalProperties": false,
    })
}

fn path_argument() -> Value {
    json!({
        "type": "object",
        "properties": {
            "path": {
                "type": "string",
                "description": "The absolute path of a MySQL/MariaDB installation folder."
            }
        },
        "required": ["path"],
        "additionalProperties": false,
    })
}

fn port_argument() -> Value {
    json!({
        "type": "object",
        "properties": {
            "port": { "type": "integer", "minimum": 1, "maximum": 65535 }
        },
        "required": ["port"],
        "additionalProperties": false,
    })
}

fn log_arguments() -> Value {
    json!({
        "type": "object",
        "properties": {
            "source": {
                "type": "string",
                "description": "A service's id or name (nginx, php, mariadb...), or a log file \
                                (nginx/error.log, sqlserver/error.log). Leave out to read a \
                                project's dev server."
            },
            "project": { "type": "string", "description": PROJECT_DESCRIPTION },
            "lines": {
                "type": "integer",
                "minimum": 1,
                "maximum": read::MAX_LOG_LINES,
                "default": read::DEFAULT_LOG_LINES
            },
            "level": { "type": "string", "enum": ["info", "warn", "error"] }
        },
        "additionalProperties": false,
    })
}

/// An object schema with `properties`, `required` among them, and nothing
/// else allowed.
fn object(properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false,
    })
}

/// Runs an async action function to its end, from a tool's blocking thread
/// (tools run off the async runtime, on Tokio's blocking pool).
fn block_on<F: Future>(future: F) -> Result<F::Output, AppError> {
    let runtime = tokio::runtime::Handle::try_current()
        .map_err(|err| AppError::Io(format!("no async runtime to run the action on: {err}")))?;
    Ok(runtime.block_on(future))
}

/// The argument `name`, one of `allowed` (any case), read as `T` — an enum
/// like `Runtime`, or the text itself. Anything else lists the choices.
fn choice<T: DeserializeOwned>(
    call: &Call<'_>,
    name: &str,
    allowed: &[&str],
) -> Result<T, AppError> {
    let given = string_arg(call, name)?.to_lowercase();
    if !allowed.contains(&given.as_str()) {
        return Err(AppError::InvalidChoice {
            what: name.to_string(),
            value: given,
            available: allowed.iter().map(|choice| choice.to_string()).collect(),
        });
    }
    serde_json::from_value(Value::String(given)).map_err(|err| AppError::InvalidArgument {
        name: name.to_string(),
        reason: err.to_string(),
    })
}

/// The `port` argument: a whole number from 1 to 65535.
fn port_arg(call: &Call<'_>) -> Result<u16, AppError> {
    optional_u64(call, "port")?
        .filter(|port| (1..=u64::from(u16::MAX)).contains(port))
        .map(|port| port as u16)
        .ok_or_else(|| AppError::InvalidArgument {
            name: "port".to_string(),
            reason: "required, a port number from 1 to 65535".to_string(),
        })
}

/// The true/false argument `name`, if given. Any other type is refused.
fn optional_bool(call: &Call<'_>, name: &str) -> Result<Option<bool>, AppError> {
    match call.args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(value)) => Ok(Some(*value)),
        Some(_) => Err(AppError::InvalidArgument {
            name: name.to_string(),
            reason: "must be true or false".to_string(),
        }),
    }
}

/// The string argument `name`, which must be there.
fn string_arg<'a>(call: &'a Call<'_>, name: &str) -> Result<&'a str, AppError> {
    optional_string(call, name)?.ok_or_else(|| AppError::InvalidArgument {
        name: name.to_string(),
        reason: "required, as text".to_string(),
    })
}

/// The string argument `name`, if given. Blank counts as not given; any
/// other type is refused.
fn optional_string<'a>(call: &'a Call<'_>, name: &str) -> Result<Option<&'a str>, AppError> {
    match call.args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.trim()).filter(|text| !text.is_empty())),
        Some(_) => Err(AppError::InvalidArgument {
            name: name.to_string(),
            reason: "must be text".to_string(),
        }),
    }
}

/// The whole-number argument `name`, if given. Any other type is refused.
fn optional_u64(call: &Call<'_>, name: &str) -> Result<Option<u64>, AppError> {
    match call.args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .map(Some)
            .ok_or_else(|| AppError::InvalidArgument {
                name: name.to_string(),
                reason: "must be a whole number".to_string(),
            }),
    }
}

/// The project the call is about: the `project` argument resolved (id,
/// name, domain or folder), or, left out, the one the AI app's workspace
/// folders point at ([`roots::pick`]). Never a guess.
fn project_arg(call: &Call<'_>) -> Result<ProjectInfo, AppError> {
    match optional_string(call, "project")? {
        Some(query) => projects::resolve(call.ctx, query),
        None => {
            let all = call.ctx.hosting.scan()?;
            roots::pick(&all, call.roots).cloned()
        }
    }
}

fn storage_paths(_call: &Call<'_>) -> Result<Value, AppError> {
    to_value(settings::storage_paths()?)
}

fn get_job(call: &Call<'_>) -> Result<Value, AppError> {
    let job = call.jobs.find(string_arg(call, "job_id")?, call.session)?;
    to_value(job.view())
}

fn list_jobs(call: &Call<'_>) -> Result<Value, AppError> {
    let jobs: Vec<_> = call
        .jobs
        .of_session(call.session)
        .iter()
        .map(|job| job.view())
        .collect();
    Ok(json!({ "jobs": jobs }))
}

fn cancel_job(call: &Call<'_>) -> Result<Value, AppError> {
    let job = call.jobs.find(string_arg(call, "job_id")?, call.session)?;
    to_value(job.cancel(call.actor.clone())?)
}

/// A result as JSON. A type that can't be is a bug, reported as one.
fn to_value<T: serde::Serialize>(value: T) -> Result<Value, AppError> {
    serde_json::to_value(value)
        .map_err(|e| AppError::Io(format!("could not encode the result: {e}")))
}

#[cfg(test)]
mod tests;
