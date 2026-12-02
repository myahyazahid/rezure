//! Who may call what over MCP: the access levels, and the one rule every
//! tool and prompt is filtered and checked by (TahapMCP-03 in
//! `docs/v3/rezure-app-v3.9-phases-tasks.md`).
//!
//! The level is the user's choice in Settings → MCP ([`Level`], stored as
//! `Settings::mcp_access`). Each tool carries a [`ToolMeta`] and each prompt
//! a [`PromptMeta`]: the lowest level that may use it, and for a destructive
//! tool the level below which every call needs the user's approval. Listing
//! (`tools/list`, `prompts/list`) and calling read that same metadata
//! through [`visible`] and [`check`], so a tool can never be listed at one
//! level and callable at another.
//!
//! | Kind | Read-only | Manage | Full access |
//! |---|---|---|---|
//! | [`ToolMeta::read`] | allow | allow | allow |
//! | [`ToolMeta::manage`] | deny | allow | allow |
//! | [`ToolMeta::destructive`] | deny | approval | allow |
//! | [`ToolMeta::data_out`] | deny | deny | allow |
//!
//! Read-only never reaches a destructive tool, not even with approval: if it
//! could, "read-only" would stop meaning what it says. And approval never
//! comes from the AI app itself — there is no argument that grants it
//! (TahapMCP-09).

use serde::Serialize;

pub use crate::config::settings::McpAccess as Level;

/// What a tool does, as MCP's tool annotations describe it to the AI app.
/// Hints the app uses to decide what to confirm with its user — Rezure's
/// own rule is [`check`], never these.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Annotations {
    /// Changes nothing at all.
    pub read_only: bool,
    /// May destroy something that can't be got back (a database, a
    /// project folder). Only meaningful when not `read_only`.
    pub destructive: bool,
    /// Calling it twice with the same arguments does no more than once.
    pub idempotent: bool,
    /// Reaches past this machine: a download, a public URL, a ticket.
    pub open_world: bool,
}

/// One tool's place in the levels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolMeta {
    /// The lowest level that lists it and may call it.
    pub min_level: Level,
    /// Calls at a level below this one need the user's approval, call by
    /// call. `None` for a tool that never does.
    pub needs_approval_below: Option<Level>,
    pub annotations: Annotations,
}

impl ToolMeta {
    /// Reads only: every level from Read-only up.
    pub const fn read() -> Self {
        Self {
            min_level: Level::ReadOnly,
            needs_approval_below: None,
            annotations: Annotations {
                read_only: true,
                destructive: false,
                idempotent: true,
                open_world: false,
            },
        }
    }

    /// Manages services, versions, projects and sharing: Manage and up, no
    /// approval.
    pub const fn manage() -> Self {
        Self {
            min_level: Level::Manage,
            needs_approval_below: None,
            annotations: Annotations {
                read_only: false,
                destructive: false,
                idempotent: false,
                open_world: false,
            },
        }
    }

    /// Drops, deletes, removes or recreates: callable from Manage, with the
    /// user's approval for each call there, and without it at Full access.
    pub const fn destructive() -> Self {
        Self {
            min_level: Level::Manage,
            needs_approval_below: Some(Level::Full),
            annotations: Annotations {
                read_only: false,
                destructive: true,
                idempotent: false,
                open_world: false,
            },
        }
    }

    /// Sends data out of Rezure or handles secrets (export, import,
    /// passwords, a support ticket): Full access only.
    pub const fn data_out() -> Self {
        Self {
            min_level: Level::Full,
            needs_approval_below: None,
            annotations: Annotations {
                read_only: false,
                destructive: false,
                idempotent: false,
                open_world: false,
            },
        }
    }

    /// The same, marked idempotent: a second identical call changes nothing
    /// more (start an already-running service).
    pub const fn idempotent(mut self) -> Self {
        self.annotations.idempotent = true;
        self
    }

    /// The same, marked as reaching past this machine.
    pub const fn open_world(mut self) -> Self {
        self.annotations.open_world = true;
        self
    }

    /// The same, marked destructive without changing its level — for a
    /// tool that may lose something but is still a managing one
    /// (`force_stop_service`, `free_port`).
    pub const fn marked_destructive(mut self) -> Self {
        self.annotations.destructive = true;
        self
    }
}

/// One prompt's place in the levels. A prompt only names tools at or below
/// its level, so this is all it needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PromptMeta {
    pub min_level: Level,
}

/// What a call at some level may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Go ahead.
    Allow,
    /// Only once the user approves this one call.
    NeedsApproval,
    /// Not at this level. `needs` is the lowest level that would allow it,
    /// for the message the AI app reads.
    Deny { needs: Level },
}

/// What a call to a tool with `meta` may do at `level`.
pub fn check(meta: &ToolMeta, level: Level) -> Decision {
    if level == Level::Off || level < meta.min_level {
        return Decision::Deny {
            needs: meta.min_level,
        };
    }
    match meta.needs_approval_below {
        Some(free_from) if level < free_from => Decision::NeedsApproval,
        _ => Decision::Allow,
    }
}

/// Whether a tool with `meta` is listed at `level`: whenever it may be
/// called at all, with approval or without.
pub fn visible(meta: &ToolMeta, level: Level) -> bool {
    !matches!(check(meta, level), Decision::Deny { .. })
}

/// Whether a prompt with `meta` is listed (and may be used) at `level`.
pub fn prompt_visible(meta: &PromptMeta, level: Level) -> bool {
    level != Level::Off && level >= meta.min_level
}

/// The sentence a denied call answers with.
pub fn denied_message(tool: &str, needs: Level, level: Level) -> String {
    if level == Level::Off {
        return "MCP is turned off in Rezure (Settings → MCP).".to_string();
    }
    format!(
        "{tool} needs the {} access level in Rezure (Settings → MCP); it's set to {}. Only the \
         user can change that.",
        needs.label(),
        level.label()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    use Decision::{Allow, NeedsApproval};

    fn deny(needs: Level) -> Decision {
        Decision::Deny { needs }
    }

    /// The whole table in the module doc, level by level, for the four
    /// kinds of tool.
    #[test]
    fn each_kind_of_tool_is_decided_by_the_level() {
        let kinds = [
            ("read", ToolMeta::read()),
            ("manage", ToolMeta::manage()),
            ("destructive", ToolMeta::destructive()),
            ("data out", ToolMeta::data_out()),
        ];
        let expected = [
            // Off, Read-only, Manage, Full access
            [deny(Level::ReadOnly), Allow, Allow, Allow],
            [deny(Level::Manage), deny(Level::Manage), Allow, Allow],
            [
                deny(Level::Manage),
                deny(Level::Manage),
                NeedsApproval,
                Allow,
            ],
            [
                deny(Level::Full),
                deny(Level::Full),
                deny(Level::Full),
                Allow,
            ],
        ];
        for ((name, meta), row) in kinds.iter().zip(expected) {
            for (level, want) in Level::ALL.into_iter().zip(row) {
                assert_eq!(check(meta, level), want, "{name} at {level:?}");
                assert_eq!(visible(meta, level), want != deny(meta.min_level));
            }
        }
    }

    /// Read-only is read-only: a destructive tool is neither listed nor
    /// callable there, approval or not.
    #[test]
    fn read_only_never_reaches_a_destructive_tool() {
        let drop_database = ToolMeta::destructive();
        assert!(!visible(&drop_database, Level::ReadOnly));
        assert_eq!(check(&drop_database, Level::ReadOnly), deny(Level::Manage));
    }

    #[test]
    fn nothing_is_listed_or_callable_while_off() {
        for meta in [
            ToolMeta::read(),
            ToolMeta::manage(),
            ToolMeta::destructive(),
            ToolMeta::data_out(),
        ] {
            assert!(!visible(&meta, Level::Off));
            assert!(matches!(check(&meta, Level::Off), Decision::Deny { .. }));
        }
        assert!(!prompt_visible(
            &PromptMeta {
                min_level: Level::ReadOnly
            },
            Level::Off
        ));
    }

    #[test]
    fn a_prompt_is_listed_from_its_level_up() {
        let troubleshoot = PromptMeta {
            min_level: Level::ReadOnly,
        };
        let new_project = PromptMeta {
            min_level: Level::Manage,
        };
        assert!(prompt_visible(&troubleshoot, Level::ReadOnly));
        assert!(!prompt_visible(&new_project, Level::ReadOnly));
        assert!(prompt_visible(&new_project, Level::Manage));
        assert!(prompt_visible(&new_project, Level::Full));
    }

    #[test]
    fn the_kinds_carry_matching_annotations() {
        assert!(ToolMeta::read().annotations.read_only);
        assert!(!ToolMeta::manage().annotations.read_only);
        assert!(ToolMeta::destructive().annotations.destructive);
        let force_stop = ToolMeta::manage().marked_destructive();
        assert!(force_stop.annotations.destructive);
        // Marking it destructive doesn't add an approval step.
        assert_eq!(check(&force_stop, Level::Manage), Allow);
        let install = ToolMeta::manage().open_world();
        assert!(install.annotations.open_world);
        assert!(ToolMeta::manage().idempotent().annotations.idempotent);
    }

    #[test]
    fn a_denied_call_says_which_level_it_needs() {
        let message = denied_message("drop_database", Level::Manage, Level::ReadOnly);
        assert!(message.contains("Auto (safe)"), "{message}");
        assert!(message.contains("Read-only"), "{message}");
        assert!(denied_message("get_status", Level::ReadOnly, Level::Off).contains("turned off"));
    }
}
