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
pub mod status;
pub mod tools;

use std::sync::Arc;

use serde::Serialize;
use tokio::sync::watch;

use crate::services::activity::{Actor, Change, Domain};
use crate::services::ctx::Ctx;
use crate::services::ops_lock;
use crate::services::settings::MCP_ACCESS_FIELD;
use crate::utils::error::AppError;
use crate::utils::sync::lock;

pub use access::Level;

/// The access level as the running MCP server follows it: the pipe opens
/// and closes on it, and each connection re-lists its tools (or closes, at
/// `Off`) when it changes. Set only by [`set_access`], alongside the saved
/// setting; read by everything in `pipe` and `server`.
///
/// It also carries the approvals waiting for the user (TahapMCP-09), which
/// the server asks and Rezure's window answers.
///
/// A cheap handle like the rest of [`Ctx`]: every clone is the same
/// channel. Tauri manages one, made from the saved level at startup.
#[derive(Clone)]
pub struct Signal {
    level: Arc<watch::Sender<Level>>,
    pub approvals: approval::Approvals,
}

impl Signal {
    pub fn new(level: Level) -> Self {
        Self {
            level: Arc::new(watch::Sender::new(level)),
            approvals: approval::Approvals::new(),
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

/// What Settings → MCP shows. Grows with the server: sessions, the bridge's
/// path, the call history (TahapMCP-12).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpStatus {
    pub access: Level,
}

/// The access level as it stands.
pub fn level(ctx: &Ctx) -> Level {
    lock(&ctx.settings.0).mcp_access
}

/// See [`McpStatus`].
pub fn status(ctx: &Ctx) -> McpStatus {
    McpStatus { access: level(ctx) }
}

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
    {
        let mut current = lock(&ctx.settings.0);
        let mut next = current.clone();
        next.mcp_access = level;
        ctx.settings.persist(&next)?;
        *current = next;
        // Under the settings lock, so the signal and the saved level can't
        // be set in opposite orders by two calls.
        ctx.mcp.set(level);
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
            (Domain::Settings, "mcp_access", Some("Manage"))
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
