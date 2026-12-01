//! Writes each MCP tool call to the history (`db::mcp_calls`) — called from
//! one place in `server`, so no tool can be left out. Arguments and error
//! messages go through [`redact`](super::redact) first.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;

use super::redact;
pub use crate::db::mcp_calls::McpCall;
use crate::db::mcp_calls::{self, NewCall};
use crate::services::ctx::Ctx;
use crate::utils::error::AppError;
use crate::utils::sync::lock;

/// The longest argument summary kept, in characters. Arguments are names and
/// short values; anything longer is cut, not stored whole.
const MAX_ARGS_CHARS: usize = 2000;

/// Whether the user had to approve a call, and what came of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Approval {
    NotNeeded,
    Approved,
    Denied,
    TimedOut,
}

impl Approval {
    pub fn as_str(self) -> &'static str {
        match self {
            Approval::NotNeeded => "not_needed",
            Approval::Approved => "approved",
            Approval::Denied => "denied",
            Approval::TimedOut => "timed_out",
        }
    }
}

/// One call, as `server` knows it once it's answered.
pub struct Call<'a> {
    pub client: &'a str,
    pub session: &'a str,
    pub tool: &'a str,
    pub args: &'a Value,
    pub approval: Approval,
    /// `Err` with the message the AI app was given.
    pub outcome: Result<(), &'a str>,
    pub started: SystemTime,
    pub took: Duration,
}

/// Records `call` in the history. Best-effort: a history that can't be
/// written is logged, never a failed call.
pub fn record(ctx: &Ctx, call: Call<'_>) {
    let Ok(db) = ctx.db() else {
        log::warn!("MCP call to {} not recorded: no database", call.tool);
        return;
    };
    let args = summarize(call.args);
    let message = call.outcome.err().map(redact::text);
    let at = call
        .started
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0);
    let row = NewCall {
        at,
        client: call.client,
        session: call.session,
        tool: call.tool,
        args: &args,
        approval: call.approval.as_str(),
        outcome: if call.outcome.is_ok() { "ok" } else { "error" },
        message: message.as_deref(),
        duration_ms: call.took.as_millis() as i64,
    };
    if let Err(err) = mcp_calls::insert(&lock(&db.0), &row) {
        log::warn!("MCP call to {} not recorded: {err}", call.tool);
    }
}

/// The newest `limit` calls, newest first — for Settings → MCP's history
/// (TahapMCP-12).
pub fn history(ctx: &Ctx, limit: i64) -> Result<Vec<McpCall>, AppError> {
    mcp_calls::list(&lock(&ctx.db()?.0), limit)
}

/// Forgets every recorded call.
pub fn clear(ctx: &Ctx) -> Result<(), AppError> {
    mcp_calls::clear(&lock(&ctx.db()?.0))
}

/// The arguments as stored: redacted JSON, cut at [`MAX_ARGS_CHARS`].
fn summarize(args: &Value) -> String {
    let text = redact::value(args.clone()).to_string();
    if text.chars().count() <= MAX_ARGS_CHARS {
        return text;
    }
    let cut: String = text.chars().take(MAX_ARGS_CHARS).collect();
    format!("{cut}…")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::services::ServiceManager;

    #[test]
    fn a_call_is_recorded_with_its_arguments_and_error_redacted() {
        let (ctx, _) = Ctx::for_test(ServiceManager::new(Vec::new()));

        record(
            &ctx,
            Call {
                client: "Cursor",
                session: "s-9",
                tool: "set_db_connection_password",
                args: &json!({ "connection": "staging", "password": "hunter2" }),
                approval: Approval::NotNeeded,
                outcome: Err("login failed for mysql://app:hunter2@db"),
                started: SystemTime::now(),
                took: Duration::from_millis(12),
            },
        );

        let calls = history(&ctx, 10).unwrap();
        assert_eq!(calls.len(), 1);
        let call = &calls[0];
        assert_eq!(call.client, "Cursor");
        assert_eq!(call.outcome, "error");
        assert_eq!(call.approval, "not_needed");
        assert_eq!(call.duration_ms, 12);
        assert!(call.args.contains("staging"), "{}", call.args);
        assert!(!call.args.contains("hunter2"), "{}", call.args);
        assert!(!call.message.as_deref().unwrap().contains("hunter2"));
    }

    #[test]
    fn long_arguments_are_cut() {
        let long = json!({ "sql": "x".repeat(5000) });
        let summary = summarize(&long);
        assert!(summary.chars().count() <= MAX_ARGS_CHARS + 1);
        assert!(summary.ends_with('…'));
    }
}
