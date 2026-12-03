//! Rezure as an MCP server (v3.9): AI apps the user already has (Claude
//! Desktop, Claude Code, Cursor, VS Code) read Rezure's state and, as far
//! as the user allows, act on it. See
//! `docs/v3/rezure-app-v3.9-phases-tasks.md`.
//!
//! What's here so far is the part everything else reads: the access level
//! ([`access`]) and the one action that changes it, [`set_access`]. Every
//! tool calls an action function in `services/` with `Actor::Mcp`, the same
//! one the UI calls; nothing in this module re-implements an action.

pub mod access;
pub mod approval;
pub mod audit;
pub mod changes;
pub mod jobs;
pub mod pipe;
pub mod prompts;
pub mod redact;
pub mod roots;
pub mod server;
pub mod sessions;
pub mod status;
pub mod tools;

use std::path::PathBuf;
use std::sync::Arc;

use serde::Serialize;
use serde_json::json;
use tokio::sync::watch;

use crate::config::settings::CodeEditor;
use crate::db::mcp_calls::McpCall;
use crate::services::activity::{Actor, Change, Domain};
use crate::services::ctx::Ctx;
use crate::services::settings::MCP_ACCESS_FIELD;
use crate::services::telemetry::Payload;
use crate::services::{editors, ops_lock};
use crate::utils::error::AppError;
use crate::utils::sync::lock;
use crate::utils::{exe_icon, install_locations};

pub use access::Level;

/// The access level as the running MCP server follows it: the pipe opens
/// and closes on it, and each connection re-lists its tools (or closes, at
/// `Off`) when it changes. Set only by [`set_access`], alongside the saved
/// setting; read by everything in `pipe` and `server`.
///
/// It also carries the approvals waiting for the user (TahapMCP-09), which
/// the server asks and Rezure's window answers, the sessions open now
/// (TahapMCP-12), and whether the pipe is open (TahapMCP-14), which Settings
/// → MCP shows.
///
/// A cheap handle like the rest of [`Ctx`]: every clone is the same
/// channel. Tauri manages one, made from the saved level at startup.
#[derive(Clone)]
pub struct Signal {
    level: Arc<watch::Sender<Level>>,
    pub approvals: approval::Approvals,
    pub sessions: sessions::Sessions,
    pub pipe: pipe::PipeHealth,
}

impl Signal {
    pub fn new(level: Level) -> Self {
        Self {
            level: Arc::new(watch::Sender::new(level)),
            approvals: approval::Approvals::new(),
            sessions: sessions::Sessions::new(),
            pipe: pipe::PipeHealth::new(),
        }
    }

    /// The level right now.
    pub fn current(&self) -> Level {
        *self.level.borrow()
    }

    /// Tells everything following the level that it's now `level`. A level
    /// that didn't change wakes no one.
    fn set(&self, level: Level) {
        self.level.send_if_modified(|current| {
            let changed = *current != level;
            *current = level;
            changed
        });
    }

    /// A receiver that wakes on each change.
    pub fn subscribe(&self) -> watch::Receiver<Level> {
        self.level.subscribe()
    }
}

/// What the MCP page shows: the level, the AI apps connected now, where
/// the bridge AI apps launch is (TahapMCP-12), and whether the pipe is open
/// or why it couldn't (TahapMCP-14).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpStatus {
    pub access: Level,
    pub sessions: Vec<sessions::SessionInfo>,
    pub bridge: Bridge,
    pub pipe: pipe::PipeStatus,
}

/// The bridge AI apps run (`rezure-mcp.exe`, beside Rezure's own exe), and
/// whether it's there: a build without it can't be connected to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Bridge {
    pub path: String,
    pub exists: bool,
}

/// The bridge's file name. Installed beside Rezure by the bundle
/// (`tauri.bundle.conf.json`), built beside it in `target/<profile>/` in
/// development (TahapMCP-05).
pub const BRIDGE_EXE: &str = "rezure-mcp.exe";

/// Where the bridge is: beside Rezure's own exe.
pub fn bridge() -> Result<Bridge, AppError> {
    let exe = std::env::current_exe()
        .map_err(|err| AppError::Io(format!("could not find Rezure's own exe: {err}")))?;
    let path: PathBuf = exe
        .parent()
        .map(|dir| dir.join(BRIDGE_EXE))
        .unwrap_or_else(|| PathBuf::from(BRIDGE_EXE));
    Ok(Bridge {
        exists: path.is_file(),
        path: path.display().to_string(),
    })
}

/// One AI app's config for connecting to Rezure, to copy and paste. Rezure
/// never writes it into the app's files itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigSnippet {
    /// `claude-desktop`, `claude-code`, `codex`, `cursor`, `vscode`,
    /// `windsurf`, `antigravity`, `gemini-cli`, `hermes`, `other`.
    pub id: &'static str,
    pub app: &'static str,
    /// Where it goes, in words.
    pub target: &'static str,
    /// `json`, `toml`, `yaml` or `shell`.
    pub language: &'static str,
    pub text: String,
    /// The app's own icon, read out of its `.exe` when it's installed here
    /// (`utils::exe_icon`), as a `data:` URL — see [`app_icon`]. `None` for
    /// one that isn't, or that runs from a terminal: the frontend draws a
    /// mark or a glyph instead.
    pub icon: Option<String>,
}

/// The server's name in every app's config.
const CONFIG_NAME: &str = "rezure";

/// The snippets for each AI app, with the bridge at `bridge`. JSON is built
/// with `serde_json`, so a path with spaces and backslashes comes out
/// escaped right. TOML (Codex) and YAML (Hermes) take the path as a JSON
/// string too: a JSON string is a valid TOML basic string and a valid YAML
/// double-quoted scalar (same `\\`, `\"` and `\uXXXX` escapes), so neither
/// needs a crate of its own.
///
/// Most apps read the same `mcpServers` block, so the long tail is covered
/// by `other`: that block, and the bridge path for an app that asks for a
/// command instead.
pub fn config_snippets(bridge: &str) -> Vec<ConfigSnippet> {
    let pretty = |value: serde_json::Value| {
        serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string())
    };
    let mcp_servers = pretty(serde_json::json!({
        "mcpServers": { CONFIG_NAME: { "command": bridge, "args": [] } }
    }));
    let quoted = serde_json::Value::from(bridge).to_string();
    vec![
        ConfigSnippet {
            id: "claude-desktop",
            app: "Claude Desktop",
            target: "claude_desktop_config.json (Settings → Developer → Edit Config), then restart Claude Desktop",
            language: "json",
            text: mcp_servers.clone(),
            icon: None,
        },
        ConfigSnippet {
            id: "claude-code",
            app: "Claude Code",
            target: "a terminal (add --scope user before the -- to use it in every project)",
            language: "shell",
            // Windows paths can't hold a double quote, so quoting is enough.
            text: format!("claude mcp add {CONFIG_NAME} -- \"{bridge}\""),
            icon: None,
        },
        ConfigSnippet {
            id: "codex",
            app: "Codex",
            target: "~/.codex/config.toml (read by both the Codex CLI and the Codex IDE extension)",
            language: "toml",
            text: format!("[mcp_servers.{CONFIG_NAME}]\ncommand = {quoted}\nargs = []"),
            icon: None,
        },
        ConfigSnippet {
            id: "cursor",
            app: "Cursor",
            target: ".cursor/mcp.json in the project (or ~/.cursor/mcp.json for every project)",
            language: "json",
            text: mcp_servers.clone(),
            icon: None,
        },
        ConfigSnippet {
            id: "vscode",
            app: "VS Code",
            target: ".vscode/mcp.json in the project",
            language: "json",
            text: pretty(serde_json::json!({
                "servers": { CONFIG_NAME: { "type": "stdio", "command": bridge, "args": [] } }
            })),
            icon: None,
        },
        ConfigSnippet {
            id: "windsurf",
            app: "Windsurf",
            target: "~/.codeium/windsurf/mcp_config.json, then refresh MCP servers in Cascade",
            language: "json",
            text: mcp_servers.clone(),
            icon: None,
        },
        ConfigSnippet {
            id: "antigravity",
            app: "Antigravity",
            target: "Antigravity's mcp_config.json (Agent panel → ⋯ → MCP Servers → Manage MCP Servers → View raw config)",
            language: "json",
            text: mcp_servers.clone(),
            icon: None,
        },
        ConfigSnippet {
            id: "gemini-cli",
            app: "Gemini CLI",
            target: "~/.gemini/settings.json (or .gemini/settings.json in the project)",
            language: "json",
            text: mcp_servers.clone(),
            icon: None,
        },
        ConfigSnippet {
            id: "hermes",
            app: "Hermes Agent",
            target: "~/.hermes/config.yaml, then run /reload-mcp in a chat",
            language: "yaml",
            text: format!("mcp_servers:\n  {CONFIG_NAME}:\n    command: {quoted}\n    args: []"),
            icon: None,
        },
        ConfigSnippet {
            id: "other",
            app: "Other app",
            target: "your app's MCP config. Most apps take this mcpServers block; one that asks for a command instead takes the \"command\" path on its own, with no arguments",
            language: "json",
            text: mcp_servers,
            icon: None,
        },
    ]
}

/// The config snippets for this machine's bridge, each with its app's icon
/// when that app is installed here.
pub fn snippets() -> Result<Vec<ConfigSnippet>, AppError> {
    let mut snippets = config_snippets(&bridge()?.path);
    for snippet in &mut snippets {
        snippet.icon = app_icon(snippet.id);
    }
    Ok(snippets)
}

/// The icon in the `.exe` of the AI app `id`, when it's installed where its
/// installer puts it. Only desktop apps: the terminal ones (Claude Code,
/// Codex, Gemini CLI, Hermes Agent) run through a script with no icon of its
/// own. Claude Desktop from the Microsoft Store lives under `WindowsApps`,
/// which isn't readable, so only its classic installer's copy is found.
/// The editors come from `services::editors`, so they're found the same way
/// as in Settings.
fn app_icon(id: &str) -> Option<String> {
    let exe = match id {
        "claude-desktop" => {
            install_locations::first(&[r"$LOCALAPPDATA\AnthropicClaude\claude.exe"])
        }
        "cursor" => editors::exe(CodeEditor::Cursor),
        "vscode" => editors::exe(CodeEditor::Vscode),
        "windsurf" => editors::exe(CodeEditor::Windsurf),
        "antigravity" => install_locations::first(&[
            r"$LOCALAPPDATA\Programs\Antigravity\Antigravity.exe",
            r"$PROGRAMFILES\Antigravity\Antigravity.exe",
        ]),
        _ => None,
    }?;
    exe_icon::data_url(&exe)
}

/// The newest `limit` (at most 1,000) MCP calls, newest first.
pub fn history(ctx: &Ctx, limit: i64) -> Result<Vec<McpCall>, AppError> {
    audit::history(ctx, limit.clamp(1, crate::db::mcp_calls::KEEP))
}

/// Forgets the call history, for `actor` — the user, from Rezure's window:
/// an AI app can't wipe the record of what it did.
pub fn clear_history(ctx: &Ctx, actor: Actor) -> Result<(), AppError> {
    if actor != Actor::Ui {
        return Err(AppError::SettingLocked {
            field: "the MCP call history".to_string(),
            by: ops_lock::actor_label(&actor),
        });
    }
    audit::clear(ctx)
}

/// The access level as it stands.
pub fn level(ctx: &Ctx) -> Level {
    lock(&ctx.settings.0).mcp_access
}

/// See [`McpStatus`].
pub fn status(ctx: &Ctx) -> McpStatus {
    McpStatus {
        access: level(ctx),
        sessions: ctx.mcp.sessions.list(),
        bridge: bridge().unwrap_or_else(|err| Bridge {
            path: err.to_string(),
            exists: false,
        }),
        pipe: ctx.mcp.pipe.get(),
    }
}

/// The telemetry event for the user changing the access level: its name is
/// the new level (`Level::telemetry_id`), its payload the previous one.
pub const ACCESS_CHANGED_EVENT: &str = "mcp.access_changed";

/// Sets the MCP access level to `level`, for `actor` — which must be the
/// user, from Rezure's own window: an AI app (or anything else) asking is
/// refused, so no level can be raised by what it controls. Saved with the
/// rest of the settings and recorded (`Settings` `mcp_access`, the level in
/// words).
///
/// Then tells the running server ([`Signal`]): the pipe opens or closes,
/// and connected AI apps are told their tool and prompt lists changed — or,
/// at `Off`, are disconnected.
pub fn set_access(ctx: &Ctx, level: Level, actor: Actor) -> Result<McpStatus, AppError> {
    if actor != Actor::Ui {
        return Err(AppError::SettingLocked {
            field: MCP_ACCESS_FIELD.to_string(),
            by: ops_lock::actor_label(&actor),
        });
    }
    let previous = {
        let mut current = lock(&ctx.settings.0);
        let previous = current.mcp_access;
        let mut next = current.clone();
        next.mcp_access = level;
        ctx.settings.persist(&next)?;
        *current = next;
        // Under the settings lock, so the signal and the saved level can't
        // be set in opposite orders by two calls.
        ctx.mcp.set(level);
        previous
    };
    // Outside the settings lock: recording telemetry takes the database's.
    // Only a real change counts, so the numbers say how many turned MCP on
    // and at which level (`docs/telemetry-contract.md`).
    if previous != level {
        ctx.record_telemetry(
            &actor,
            ACCESS_CHANGED_EVENT,
            Some(level.telemetry_id()),
            Payload::Json(json!({ "previous": previous.telemetry_id() })),
        );
    }
    ctx.record_activity(
        Change::new(actor, Domain::Settings, "mcp_access", "settings").detail(level.label()),
    );
    Ok(status(ctx))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::ServiceManager;

    /// A path with spaces and backslashes (and a user name like this
    /// machine's) comes out as valid JSON holding exactly that path.
    #[test]
    fn config_snippets_escape_the_bridge_path() {
        let path = r"C:\Users\- LENOVO -\AppData\Local\Rezure\rezure-mcp.exe";
        let snippets = config_snippets(path);

        let ids: Vec<&str> = snippets.iter().map(|snippet| snippet.id).collect();
        assert_eq!(
            ids,
            [
                "claude-desktop",
                "claude-code",
                "codex",
                "cursor",
                "vscode",
                "windsurf",
                "antigravity",
                "gemini-cli",
                "hermes",
                "other"
            ]
        );
        for snippet in snippets.iter().filter(|snippet| snippet.language == "json") {
            let value: serde_json::Value = serde_json::from_str(&snippet.text)
                .unwrap_or_else(|err| panic!("{}: {err}\n{}", snippet.id, snippet.text));
            let server = if snippet.id == "vscode" {
                assert_eq!(value["servers"]["rezure"]["type"], "stdio");
                &value["servers"]["rezure"]
            } else {
                &value["mcpServers"]["rezure"]
            };
            assert_eq!(server["command"], path, "{}", snippet.id);
        }
        assert_eq!(
            snippets[1].text,
            format!("claude mcp add rezure -- \"{path}\"")
        );
    }

    /// Codex's TOML and Hermes's YAML hold the path as a double-quoted
    /// string with its backslashes escaped, under the keys each app reads.
    #[test]
    fn toml_and_yaml_snippets_quote_the_bridge_path() {
        let path = r#"C:\Users\- LENOVO -\Rezure "x"\rezure-mcp.exe"#;
        let snippets = config_snippets(path);
        let text = |id: &str| {
            snippets
                .iter()
                .find(|snippet| snippet.id == id)
                .map(|snippet| snippet.text.clone())
                .unwrap_or_else(|| panic!("no {id} snippet"))
        };
        // Both formats read the value back with JSON's escapes.
        let value_after = |text: &str, key: &str| -> String {
            let line = text
                .lines()
                .find_map(|line| line.trim_start().strip_prefix(key))
                .unwrap_or_else(|| panic!("no {key} in {text}"));
            serde_json::from_str(line.trim()).unwrap_or_else(|err| panic!("{err}: {line}"))
        };

        let codex = text("codex");
        assert!(codex.starts_with("[mcp_servers.rezure]\n"), "{codex}");
        assert!(codex.ends_with("\nargs = []"), "{codex}");
        assert_eq!(value_after(&codex, "command = "), path);
        assert!(codex.contains(r"C:\\Users\\"), "{codex}");

        let hermes = text("hermes");
        assert!(hermes.starts_with("mcp_servers:\n  rezure:\n"), "{hermes}");
        assert!(hermes.ends_with("\n    args: []"), "{hermes}");
        assert_eq!(value_after(&hermes, "command: "), path);
    }

    #[test]
    fn the_bridge_is_looked_for_beside_rezure() {
        let bridge = bridge().unwrap();
        let exe = std::env::current_exe().unwrap();
        assert_eq!(
            PathBuf::from(&bridge.path).parent(),
            exe.parent(),
            "{bridge:?}"
        );
        assert!(bridge.path.ends_with(BRIDGE_EXE));
    }

    #[test]
    fn only_the_user_clears_the_history() {
        let ctx = ctx();
        let err = clear_history(
            &ctx,
            Actor::Mcp {
                client: "Claude Code".to_string(),
            },
        )
        .unwrap_err();
        assert!(matches!(err, AppError::SettingLocked { .. }), "{err:?}");
        clear_history(&ctx, Actor::Ui).unwrap();
        assert!(history(&ctx, 50).unwrap().is_empty());
    }

    fn ctx() -> Ctx {
        Ctx::for_test(ServiceManager::new(Vec::new())).0
    }

    #[test]
    fn off_until_the_user_chooses_a_level() {
        assert_eq!(level(&ctx()), Level::Off);
    }

    #[test]
    fn the_user_sets_the_level_and_it_is_recorded() {
        let ctx = ctx();

        let status = set_access(&ctx, Level::Manage, Actor::Ui).unwrap();

        assert_eq!(status.access, Level::Manage);
        assert_eq!(level(&ctx), Level::Manage);
        assert_eq!(ctx.mcp.current(), Level::Manage);
        let entries = ctx.activity.after(0);
        assert_eq!(entries.len(), 1);
        assert_eq!(
            (
                entries[0].domain,
                entries[0].action.as_str(),
                entries[0].detail.as_deref()
            ),
            (Domain::Settings, "mcp_access", Some("Auto (safe)"))
        );
    }

    /// The new level goes to telemetry with the one before it, by its
    /// stable id rather than its label, and only when it really changed.
    #[test]
    fn a_change_of_level_is_reported_once() {
        let (ctx, sink) = Ctx::for_test(ServiceManager::new(Vec::new()));

        set_access(&ctx, Level::Manage, Actor::Ui).unwrap();
        set_access(&ctx, Level::Manage, Actor::Ui).unwrap();
        set_access(&ctx, Level::Full, Actor::Ui).unwrap();

        let reported: Vec<(String, Option<String>, Option<serde_json::Value>)> = sink
            .telemetry()
            .into_iter()
            .map(|event| (event.event_type, event.event_name, event.payload.build()))
            .collect();
        assert_eq!(
            reported,
            [
                (
                    ACCESS_CHANGED_EVENT.to_string(),
                    Some("manage".to_string()),
                    Some(json!({ "previous": "off" }))
                ),
                (
                    ACCESS_CHANGED_EVENT.to_string(),
                    Some("full".to_string()),
                    Some(json!({ "previous": "manage" }))
                ),
            ]
        );
    }

    /// Nobody but the user changes it: not an AI app over MCP, and not
    /// Rezure's own startup or supervisor either.
    #[test]
    fn only_the_user_may_change_the_level() {
        let ctx = ctx();
        set_access(&ctx, Level::ReadOnly, Actor::Ui).unwrap();

        for actor in [
            Actor::Mcp {
                client: "Claude Code".to_string(),
            },
            Actor::Supervisor,
            Actor::Startup,
        ] {
            let err = set_access(&ctx, Level::Full, actor.clone()).unwrap_err();
            assert!(
                matches!(err, AppError::SettingLocked { ref field, .. } if field == MCP_ACCESS_FIELD),
                "{actor:?}: {err:?}"
            );
        }
        assert_eq!(level(&ctx), Level::ReadOnly);
        assert_eq!(ctx.mcp.current(), Level::ReadOnly);
        assert_eq!(ctx.activity.after(0).len(), 1);
    }

    #[test]
    fn the_signal_wakes_followers_only_on_a_real_change() {
        let signal = Signal::new(Level::Off);
        let mut follower = signal.subscribe();

        signal.set(Level::Off);
        assert!(!follower.has_changed().unwrap());

        signal.set(Level::ReadOnly);
        assert!(follower.has_changed().unwrap());
        assert_eq!(*follower.borrow_and_update(), Level::ReadOnly);
    }
}
