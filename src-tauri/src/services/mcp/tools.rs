//! The tools Rezure offers over MCP, each a door like a command: take the
//! arguments, resolve them, call **one** action or read function in
//! `services/`, shape the result for the AI app (the v3.9 target rule 1 in
//! `docs/v3/rezure-app-v3.9-phases-tasks.md`). A tool takes no `ops_lock`
//! key, records no activity, and touches no file or process itself — the
//! function it calls does all of that.
//!
//! Every tool is one [`ToolDef`] in [`REGISTRY`], with its place in the
//! access levels ([`ToolMeta`]). `server` lists and checks them from that
//! one table. The read tools arrive in TahapMCP-08 and the rest in
//! TahapMCP-10; for now there's the one that proves the path end to end.

use serde_json::{json, Map, Value};

use super::access::ToolMeta;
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
}

/// One tool.
pub struct ToolDef {
    pub name: &'static str,
    /// Shown by AI apps that display a human name.
    pub title: &'static str,
    /// What the AI app reads to decide when to call it — the most important
    /// text here: be specific about what it returns and when it helps.
    pub description: &'static str,
    pub meta: ToolMeta,
    /// The JSON Schema of its arguments.
    pub input_schema: fn() -> Value,
    /// Runs it, off the async runtime (actions block). The value becomes
    /// the tool's structured result, after `redact`.
    pub run: fn(&Call<'_>) -> Result<Value, AppError>,
}

/// Every tool Rezure offers.
pub static REGISTRY: &[ToolDef] = &[ToolDef {
    name: "storage_paths",
    title: "Rezure folders",
    description: "Where Rezure keeps things on this machine: the projects folder (www), \
                  downloaded binaries, the PHP drop-in folder and database exports. Use it \
                  instead of guessing paths - Rezure isn't Laragon or XAMPP and doesn't use \
                  C:\\laragon or C:\\xampp.",
    meta: ToolMeta::read(),
    input_schema: no_arguments,
    run: storage_paths,
}];

/// The tool called `name`.
pub fn find(name: &str) -> Option<&'static ToolDef> {
    REGISTRY.iter().find(|tool| tool.name == name)
}

/// The schema of a tool that takes nothing.
fn no_arguments() -> Value {
    json!({ "type": "object", "properties": {}, "additionalProperties": false })
}

fn storage_paths(_call: &Call<'_>) -> Result<Value, AppError> {
    to_value(settings::storage_paths()?)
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
