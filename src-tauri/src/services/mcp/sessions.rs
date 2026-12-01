//! Which AI apps are connected right now, for Settings → MCP (TahapMCP-12).
//!
//! The server opens an entry when a connection's session starts, names it
//! once the app says who it is, and closes it when the connection ends.
//! Each change is announced to the window as [`CHANGED_EVENT`].

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

use crate::services::ctx::Ctx;
use crate::utils::sync::lock;

/// Sent (without a payload) whenever a session opens, is named or closes.
pub const CHANGED_EVENT: &str = "mcp://sessions";

/// One connected AI app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfo {
    pub id: String,
    /// The app's name, once it has said it.
    pub client: Option<String>,
    /// When it connected, in milliseconds since the Unix epoch.
    pub since: u64,
}

/// The sessions open now. A cheap handle (it travels in `ctx.mcp`).
#[derive(Clone, Default)]
pub struct Sessions(Arc<Mutex<BTreeMap<String, SessionInfo>>>);

impl Sessions {
    pub fn new() -> Self {
        Self::default()
    }

    /// Opens session `id`, unnamed.
    pub fn open(&self, ctx: &Ctx, id: &str) {
        lock(&self.0).insert(
            id.to_string(),
            SessionInfo {
                id: id.to_string(),
                client: None,
                since: now_ms(),
            },
        );
        ctx.emit(CHANGED_EVENT, &());
    }

    /// Names session `id` `client`, if that's news.
    pub fn name(&self, ctx: &Ctx, id: &str, client: &str) {
        let changed = match lock(&self.0).get_mut(id) {
            Some(session) if session.client.as_deref() != Some(client) => {
                session.client = Some(client.to_string());
                true
            }
            _ => false,
        };
        if changed {
            ctx.emit(CHANGED_EVENT, &());
        }
    }

    /// Closes session `id`.
    pub fn close(&self, ctx: &Ctx, id: &str) {
        if lock(&self.0).remove(id).is_some() {
            ctx.emit(CHANGED_EVENT, &());
        }
    }

    /// Every open session, oldest first.
    pub fn list(&self) -> Vec<SessionInfo> {
        let mut sessions: Vec<SessionInfo> = lock(&self.0).values().cloned().collect();
        sessions.sort_by_key(|session| session.since);
        sessions
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::ServiceManager;

    #[test]
    fn a_session_opens_is_named_once_and_closes() {
        let (ctx, sink) = Ctx::for_test(ServiceManager::new(Vec::new()));
        let sessions = Sessions::new();

        sessions.open(&ctx, "s-1");
        sessions.name(&ctx, "s-1", "Claude Code");
        sessions.name(&ctx, "s-1", "Claude Code");
        assert_eq!(sessions.list()[0].client.as_deref(), Some("Claude Code"));

        sessions.close(&ctx, "s-1");
        sessions.close(&ctx, "s-1");
        assert!(sessions.list().is_empty());
        let told = sink
            .emitted()
            .iter()
            .filter(|(event, _)| event == CHANGED_EVENT)
            .count();
        assert_eq!(told, 3, "open, named, closed - nothing for repeats");
    }
}
