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
//! and runs as a job (`jobs`). The read tools arrive in TahapMCP-08 and the
//! rest in TahapMCP-10.

use serde_json::{json, Map, Value};

use super::access::ToolMeta;
use super::jobs::{JobKind, Jobs};
use crate::services::activity::Actor;
use crate::services::ctx::Ctx;
use crate::services::settings;
use crate::utils::error::AppError;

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
}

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
    /// The JSON Schema of its arguments.
    pub input_schema: fn() -> Value,
    /// Runs it, off the async runtime (actions block). The value becomes
    /// the tool's structured result, after `redact`.
    pub run: fn(&Call<'_>) -> Result<Value, AppError>,
}

/// Every tool Rezure offers.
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
    },
    ToolDef {
        name: "get_job",
        title: "Job status",
        description: "Where a long task you started is: running (with its progress), succeeded \
                      (with its result), failed, cancelled, or interrupted_by_user (the user \
                      stopped it in Rezure - ask them before starting it again). A tool that \
                      takes long answers with a jobId instead of its result; pass it here.",
        meta: ToolMeta::read(),
        job: JobKind::Quick,
        input_schema: job_id_argument,
        run: get_job,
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
    },
];

/// The tool called `name`.
pub fn find(name: &str) -> Option<&'static ToolDef> {
    REGISTRY.iter().find(|tool| tool.name == name)
}

/// The schema of a tool that takes nothing.
fn no_arguments() -> Value {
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

/// The string argument `name`, which must be there.
fn string_arg<'a>(call: &'a Call<'_>, name: &str) -> Result<&'a str, AppError> {
    call.args
        .get(name)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| AppError::InvalidArgument {
            name: name.to_string(),
            reason: "required, as text".to_string(),
        })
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
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn every_tool_has_a_unique_name_a_description_and_an_object_schema() {
        let mut names = HashSet::new();
        for tool in REGISTRY {
            assert!(names.insert(tool.name), "{} listed twice", tool.name);
            assert!(!tool.description.is_empty(), "{}", tool.name);
            assert_eq!((tool.input_schema)()["type"], "object", "{}", tool.name);
        }
    }
}
