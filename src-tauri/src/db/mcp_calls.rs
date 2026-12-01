//! The MCP call history: one row per tool an AI app called over MCP
//! (TahapMCP-04). Written only by `services::mcp::audit`, which hands over
//! arguments and messages already redacted. The only record of MCP calls in
//! a release build, where no logger is installed.

use rusqlite::Connection;
use serde::Serialize;

use crate::utils::error::AppError;

/// How many rows are kept; the oldest go past that.
pub const KEEP: i64 = 1000;

fn db_err(e: rusqlite::Error) -> AppError {
    AppError::Database(e.to_string())
}

/// One call, as stored and as Settings → MCP lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpCall {
    pub id: i64,
    /// When the call came in, in milliseconds since the Unix epoch.
    pub at: i64,
    /// The AI app, as it introduced itself (`clientInfo.name`).
    pub client: String,
    /// The connection it came over, so one app's calls can be told apart
    /// from another session of the same app.
    pub session: String,
    pub tool: String,
    /// The arguments, as redacted JSON.
    pub args: String,
    /// Whether the user had to approve it, and what they said:
    /// `not_needed`, `approved`, `denied`, `timed_out`.
    pub approval: String,
    /// `ok` or `error`.
    pub outcome: String,
    /// The error's message (redacted) when `outcome` is `error`.
    pub message: Option<String>,
    pub duration_ms: i64,
}

/// What a new row holds; the id is the database's.
pub struct NewCall<'a> {
    pub at: i64,
    pub client: &'a str,
    pub session: &'a str,
    pub tool: &'a str,
    pub args: &'a str,
    pub approval: &'a str,
    pub outcome: &'a str,
    pub message: Option<&'a str>,
    pub duration_ms: i64,
}

/// Stores one call, then drops whatever is older than the newest [`KEEP`].
pub fn insert(conn: &Connection, call: &NewCall<'_>) -> Result<(), AppError> {
    conn.execute(
        "INSERT INTO mcp_calls
           (at, client, session, tool, args, approval, outcome, message, duration_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        rusqlite::params![
            call.at,
            call.client,
            call.session,
            call.tool,
            call.args,
            call.approval,
            call.outcome,
            call.message,
            call.duration_ms,
        ],
    )
    .map_err(db_err)?;
    conn.execute(
        "DELETE FROM mcp_calls WHERE id <= (SELECT MAX(id) FROM mcp_calls) - ?1",
        [KEEP],
    )
    .map_err(db_err)?;
    Ok(())
}

/// The newest `limit` calls, newest first.
pub fn list(conn: &Connection, limit: i64) -> Result<Vec<McpCall>, AppError> {
    let mut stmt = conn
        .prepare(
            "SELECT id, at, client, session, tool, args, approval, outcome, message, duration_ms
             FROM mcp_calls ORDER BY id DESC LIMIT ?1",
        )
        .map_err(db_err)?;
    let rows = stmt
        .query_map([limit], |row| {
            Ok(McpCall {
                id: row.get(0)?,
                at: row.get(1)?,
                client: row.get(2)?,
                session: row.get(3)?,
                tool: row.get(4)?,
                args: row.get(5)?,
                approval: row.get(6)?,
                outcome: row.get(7)?,
                message: row.get(8)?,
                duration_ms: row.get(9)?,
            })
        })
        .map_err(db_err)?;
    rows.map(|row| row.map_err(db_err)).collect()
}

/// Forgets every call.
pub fn clear(conn: &Connection) -> Result<(), AppError> {
    conn.execute("DELETE FROM mcp_calls", []).map_err(db_err)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::init_migrations_for_test;

    fn call(tool: &str, at: i64) -> NewCall<'_> {
        NewCall {
            at,
            client: "Claude Code",
            session: "s-1",
            tool,
            args: "{}",
            approval: "not_needed",
            outcome: "ok",
            message: None,
            duration_ms: 3,
        }
    }

    #[test]
    fn calls_are_listed_newest_first_and_cleared() {
        let conn = init_migrations_for_test();
        insert(&conn, &call("get_status", 1)).unwrap();
        insert(&conn, &call("list_projects", 2)).unwrap();

        let listed = list(&conn, 10).unwrap();
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].tool, "list_projects");
        assert_eq!(listed[1].client, "Claude Code");

        clear(&conn).unwrap();
        assert!(list(&conn, 10).unwrap().is_empty());
    }

    #[test]
    fn only_the_newest_thousand_are_kept() {
        let conn = init_migrations_for_test();
        for at in 0..(KEEP + 25) {
            insert(&conn, &call("get_status", at)).unwrap();
        }

        let all = list(&conn, KEEP * 2).unwrap();
        assert_eq!(all.len() as i64, KEEP);
        assert_eq!(all[0].at, KEEP + 24);
        assert_eq!(all.last().unwrap().at, 25);
    }
}
