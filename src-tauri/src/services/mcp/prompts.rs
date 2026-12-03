//! Prompts: ready-made workflows an AI app offers as slash commands
//! (`/mcp__rezure__troubleshoot` in Claude Code), TahapMCP-11.
//!
//! Each is a Markdown file in `src-tauri/agent-docs/prompts/`, embedded at
//! build time: the tools to call in order, what to check, and the shape of
//! the final report — so a good result doesn't depend on the AI app happening
//! to pick the right order. Listed by access level like tools.
//!
//! The files follow three conventions, which the tests check:
//!
//! - a tool is written `` `tool_name` ``, and must be callable at every
//!   level the text is shown at;
//! - another prompt is written `` `/prompt-name` ``;
//! - `<!-- if manage -->` … `<!-- end -->` (or `full`) is only kept at that
//!   level and up, `<!-- unless manage -->` … `<!-- end -->` only below it —
//!   on lines of their own, or inline.

use serde_json::{Map, Value};

use super::access::{Level, PromptMeta};
use crate::services::ctx::Ctx;
use crate::services::{database, frameworks, scaffold};
use crate::utils::error::AppError;

/// What a prompt argument's completions come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Completes {
    Project,
    Database,
    Framework,
    Port,
}

/// One argument of a prompt.
#[derive(Debug, Clone, Copy)]
pub struct PromptArg {
    pub name: &'static str,
    pub description: &'static str,
    pub required: bool,
    pub completes: Option<Completes>,
}

/// One prompt.
#[derive(Debug, Clone, Copy)]
pub struct PromptDef {
    pub name: &'static str,
    pub title: &'static str,
    /// What the AI app shows beside the slash command.
    pub description: &'static str,
    pub meta: PromptMeta,
    pub arguments: &'static [PromptArg],
    /// The workflow, in Markdown with the conventions in the module docs.
    pub text: &'static str,
}

const fn level(min_level: Level) -> PromptMeta {
    PromptMeta { min_level }
}

const PROJECT: PromptArg = PromptArg {
    name: "project",
    description: "The project's id, name or domain. Left out, Rezure works it out from your \
                  workspace folder.",
    required: false,
    completes: Some(Completes::Project),
};

const DATABASE: PromptArg = PromptArg {
    name: "database",
    description: "The database's name.",
    required: true,
    completes: Some(Completes::Database),
};

/// Every prompt Rezure offers.
pub static REGISTRY: &[PromptDef] = &[
    PromptDef {
        name: "troubleshoot",
        title: "Troubleshoot Rezure",
        description: "Find out why something in Rezure doesn't work: status, doctor, the logs \
                      of what's failing, causes in order, and the fix.",
        meta: level(Level::ReadOnly),
        arguments: &[PromptArg {
            name: "symptom",
            description: "What's wrong, in your words: \"the site shows 502\".",
            required: false,
            completes: None,
        }],
        text: include_str!("../../../agent-docs/prompts/troubleshoot.md"),
    },
    PromptDef {
        name: "diagnose-project",
        title: "Diagnose a project",
        description: "Check one project against Rezure: extensions, PHP version against \
                      composer.json, its database, its logs.",
        meta: level(Level::ReadOnly),
        arguments: &[PROJECT],
        text: include_str!("../../../agent-docs/prompts/diagnose-project.md"),
    },
    PromptDef {
        name: "health-check",
        title: "Health check",
        description: "A health report of the whole setup: services, ports, versions (and newer \
                      ones available), LocalDB, PHP's HTTPS.",
        meta: level(Level::ReadOnly),
        arguments: &[],
        text: include_str!("../../../agent-docs/prompts/health-check.md"),
    },
    PromptDef {
        name: "explain-setup",
        title: "Explain my setup",
        description: "How this Rezure is set up, for someone new to it: what runs, where \
                      things are, the projects and their URLs, how PHP settings work.",
        meta: level(Level::ReadOnly),
        arguments: &[],
        text: include_str!("../../../agent-docs/prompts/explain-setup.md"),
    },
    PromptDef {
        name: "configure-env",
        title: "Values for .env",
        description: "The right .env values for a project (database, APP_URL, Redis, mail through \
                      Mailpit) from Rezure's actual state.",
        meta: level(Level::ReadOnly),
        arguments: &[
            PROJECT,
            PromptArg {
                name: "framework",
                description: "The framework whose naming to use, when it isn't the project's \
                              own.",
                required: false,
                completes: Some(Completes::Framework),
            },
        ],
        text: include_str!("../../../agent-docs/prompts/configure-env.md"),
    },
    PromptDef {
        name: "fix-port-conflict",
        title: "Fix a port conflict",
        description: "Find who holds a port, free it if it's Rezure's own leftover, or explain \
                      how to stop what holds it.",
        meta: level(Level::Manage),
        arguments: &[PromptArg {
            name: "port",
            description: "The port: 80, 443, 3306...",
            required: true,
            completes: Some(Completes::Port),
        }],
        text: include_str!("../../../agent-docs/prompts/fix-port-conflict.md"),
    },
    PromptDef {
        name: "match-php-version",
        title: "Match a project's PHP version",
        description: "Serve a project on a PHP version its composer.json accepts, installing \
                      one if needed.",
        meta: level(Level::Manage),
        arguments: &[PROJECT],
        text: include_str!("../../../agent-docs/prompts/match-php-version.md"),
    },
    PromptDef {
        name: "new-project",
        title: "New project",
        description: "Create a project from a template and get it ready: runtimes, hosts \
                      file, .env values, database.",
        meta: level(Level::Manage),
        arguments: &[
            PromptArg {
                name: "framework",
                description: "The framework or template: laravel, wordpress...",
                required: true,
                completes: Some(Completes::Framework),
            },
            PromptArg {
                name: "name",
                description: "The project's name: lowercase letters, digits and dashes.",
                required: true,
                completes: None,
            },
            PromptArg {
                name: "php",
                description: "A PHP version to run it on.",
                required: false,
                completes: None,
            },
        ],
        text: include_str!("../../../agent-docs/prompts/new-project.md"),
    },
    PromptDef {
        name: "adopt-database",
        title: "Adopt an existing database",
        description: "Run Rezure's database server on an existing MySQL/MariaDB data folder \
                      (Laragon's, XAMPP's), without copying it.",
        meta: level(Level::Manage),
        arguments: &[PromptArg {
            name: "path",
            description: "The MySQL/MariaDB installation folder, when it's not in the usual \
                          place: D:\\laragon\\bin\\mysql\\mysql-8.0.30.",
            required: false,
            completes: None,
        }],
        text: include_str!("../../../agent-docs/prompts/adopt-database.md"),
    },
    PromptDef {
        name: "migrate-from-laragon",
        title: "Move from Laragon",
        description: "Bring Laragon's projects, PHP versions and database into Rezure, \
                      without moving any files.",
        meta: level(Level::Manage),
        arguments: &[PromptArg {
            name: "laragon_path",
            description: "Laragon's folder, when it's not C:\\laragon.",
            required: false,
            completes: None,
        }],
        text: include_str!("../../../agent-docs/prompts/migrate-from-laragon.md"),
    },
    PromptDef {
        name: "share-project",
        title: "Share a project",
        description: "Share a project publicly through a Cloudflare tunnel, after warning \
                      that anyone with the link can open it.",
        meta: level(Level::Manage),
        arguments: &[PROJECT],
        text: include_str!("../../../agent-docs/prompts/share-project.md"),
    },
    PromptDef {
        name: "backup-database",
        title: "Back up a database",
        description: "Export a database to a dump file and say where it is.",
        meta: level(Level::Full),
        arguments: &[DATABASE],
        text: include_str!("../../../agent-docs/prompts/backup-database.md"),
    },
    PromptDef {
        name: "reset-database",
        title: "Reset a database",
        description: "Drop a database and create it again empty, offering a backup first. At \
                      Manage, the drop needs the user's approval.",
        meta: level(Level::Manage),
        arguments: &[DATABASE],
        text: include_str!("../../../agent-docs/prompts/reset-database.md"),
    },
];

/// The prompt called `name`.
pub fn find(name: &str) -> Option<&'static PromptDef> {
    REGISTRY.iter().find(|prompt| prompt.name == name)
}

/// How long an argument value can be, in characters.
const MAX_ARGUMENT: usize = 500;

/// The prompt's message at `level`, with `args`: what was given (and what
/// wasn't), the access level, and the workflow with only what applies at
/// that level. A required argument left out is refused.
pub fn render(
    prompt: &PromptDef,
    level: Level,
    args: &Map<String, Value>,
) -> Result<String, AppError> {
    let mut text = format!("# Rezure: {}\n\n", prompt.title);
    if !prompt.arguments.is_empty() {
        text.push_str("Arguments:\n");
        for arg in prompt.arguments {
            match argument(args, arg.name) {
                Some(value) => text.push_str(&format!("- {}: {value}\n", arg.name)),
                None if arg.required => {
                    return Err(AppError::InvalidArgument {
                        name: arg.name.to_string(),
                        reason: format!("{} needs it: {}", prompt.name, arg.description),
                    })
                }
                None if arg.completes == Some(Completes::Project) => text.push_str(
                    "- project: not given - leave it out of tool calls: Rezure works it out \
                     from your workspace folder, or lists the projects to ask the user about.\n",
                ),
                None => text.push_str(&format!("- {}: not given\n", arg.name)),
            }
        }
        text.push('\n');
    }
    text.push_str(&format!(
        "Rezure's MCP access level is {}: use only the tools you're offered.\n\n",
        level.label()
    ));
    text.push_str(&for_level(prompt.text, level)?);
    Ok(text)
}

/// The value of argument `name`, on one line and not too long; `None` when
/// it's missing or blank.
fn argument(args: &Map<String, Value>, name: &str) -> Option<String> {
    let value = match args.get(name)? {
        Value::String(text) => text.clone(),
        Value::Null => return None,
        other => other.to_string(),
    };
    let value: String = value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MAX_ARGUMENT)
        .collect();
    (!value.is_empty()).then_some(value)
}

/// `text` with its `<!-- if … -->`/`<!-- unless … -->` blocks kept or
/// dropped for `level`. A marker alone on its line takes the line with it.
/// An unknown or unbalanced marker is an error (a mistake in the file).
pub fn for_level(text: &str, level: Level) -> Result<String, AppError> {
    let mut out = String::new();
    // Whether each open block is shown; text shows when all of them are.
    let mut open: Vec<bool> = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(marker) = whole_marker(trimmed) {
            apply(marker, level, &mut open)?;
            continue;
        }
        let mut rest = line;
        let mut kept = String::new();
        while let Some(start) = rest.find("<!--") {
            if open.iter().all(|shown| *shown) {
                kept.push_str(&rest[..start]);
            }
            let end = rest[start..]
                .find("-->")
                .map(|end| start + end + 3)
                .ok_or_else(|| bad_marker(rest))?;
            apply(&rest[start..end], level, &mut open)?;
            rest = &rest[end..];
        }
        if open.iter().all(|shown| *shown) {
            kept.push_str(rest);
            out.push_str(&kept);
            out.push('\n');
        } else if !kept.is_empty() {
            out.push_str(&kept);
            out.push('\n');
        }
    }
    if !open.is_empty() {
        return Err(bad_marker("a block without <!-- end -->"));
    }
    Ok(out)
}

/// The marker `line` is made of alone, if it is one.
fn whole_marker(line: &str) -> Option<&str> {
    (line.starts_with("<!--") && line.ends_with("-->") && line.matches("<!--").count() == 1)
        .then_some(line)
}

fn apply(marker: &str, level: Level, open: &mut Vec<bool>) -> Result<(), AppError> {
    let words: Vec<&str> = marker
        .trim_start_matches("<!--")
        .trim_end_matches("-->")
        .split_whitespace()
        .collect();
    match words.as_slice() {
        ["end"] => {
            open.pop().ok_or_else(|| bad_marker(marker))?;
        }
        [kind @ ("if" | "unless"), name] => {
            let at = match *name {
                "manage" => Level::Manage,
                "full" => Level::Full,
                _ => return Err(bad_marker(marker)),
            };
            let reached = level >= at;
            open.push(if *kind == "if" { reached } else { !reached });
        }
        _ => return Err(bad_marker(marker)),
    }
    Ok(())
}

fn bad_marker(marker: &str) -> AppError {
    AppError::Io(format!("a prompt file has a bad level marker: {marker}"))
}

/// Completions for an argument that `completes`, starting with `typed`
/// (any case), sorted. Best-effort: a source that can't be read (the
/// database server is down) completes nothing.
pub fn complete(ctx: &Ctx, completes: Completes, typed: &str) -> Vec<String> {
    let mut values: Vec<String> = match completes {
        Completes::Project => ctx
            .hosting
            .scan()
            .map(|projects| projects.into_iter().map(|project| project.id).collect())
            .unwrap_or_default(),
        Completes::Database => database::list_databases()
            .map(|databases| databases.into_iter().map(|db| db.name).collect())
            .unwrap_or_default(),
        Completes::Framework => scaffold::TEMPLATES
            .iter()
            .map(|template| template.id.to_string())
            .chain(
                frameworks::registry()
                    .catalog()
                    .frameworks
                    .into_iter()
                    .map(|framework| framework.id),
            )
            .collect(),
        Completes::Port => {
            let mut ports: Vec<u16> = ctx
                .services
                .list()
                .into_iter()
                .filter(|service| service.installed)
                .flat_map(|service| service.ports)
                .chain([80, 443, 3306, 5432])
                .collect();
            // In number order, not text order (80 before 443).
            ports.sort_unstable();
            ports.dedup();
            return ports
                .into_iter()
                .map(|port| port.to_string())
                .filter(|port| port.starts_with(typed.trim()))
                .collect();
        }
    };
    let typed = typed.to_lowercase();
    values.retain(|value| value.to_lowercase().starts_with(&typed));
    values.sort();
    values.dedup();
    values
}

#[cfg(test)]
mod tests;
