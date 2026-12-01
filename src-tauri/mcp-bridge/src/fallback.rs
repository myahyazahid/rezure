//! What the bridge answers when it can't reach Rezure: a tiny MCP server
//! whose every answer says why, so the AI app shows the user something
//! they can act on instead of "server failed to start".
//!
//! The one part of the bridge that understands MCP, and kept that small on
//! purpose: it answers `initialize`, `ping` and the list methods, lists one
//! tool whose description is the reason, and fails every call with it.

use std::io::{self, BufRead, Write};

use serde_json::{json, Value};

/// Why Rezure can't be reached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unavailable {
    /// No pipe, and no Rezure process either.
    NotRunning,
    /// Rezure is running, but its pipe isn't open: the level is Off.
    TurnedOff,
    /// Something answers on the pipe's name, but it isn't Rezure.
    NotRezure { holder: String },
    /// The pipe was there and couldn't be opened.
    Failed(String),
}

impl Unavailable {
    /// The sentence the AI app and its user read.
    pub fn message(&self) -> String {
        match self {
            Unavailable::NotRunning => {
                "Rezure is not running. Open Rezure and try again.".to_string()
            }
            Unavailable::TurnedOff => "MCP is turned off in Rezure (Settings → MCP).".to_string(),
            Unavailable::NotRezure { holder } => format!(
                "Rezure's MCP pipe is held by another program ({holder}), so the connection was \
                 refused. Close that program, then restart Rezure."
            ),
            Unavailable::Failed(reason) => {
                format!("Couldn't connect to Rezure: {reason}. Restart Rezure and try again.")
            }
        }
    }
}

/// The protocol versions answered with `initialize`. A client asking for
/// another gets the newest of these.
const KNOWN_VERSIONS: &[&str] = &["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];

/// Answers `input` (one JSON-RPC message per line) on `output` until input
/// ends, every answer saying `why`.
pub fn serve(input: impl BufRead, mut output: impl Write, why: &Unavailable) -> io::Result<()> {
    let message = why.message();
    for line in input.lines() {
        let line = line?;
        let Ok(request) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if let Some(response) = answer(&request, &message) {
            writeln!(output, "{response}")?;
            output.flush()?;
        }
    }
    Ok(())
}

/// The answer to one message, or `None` for a notification (no `id`).
fn answer(request: &Value, message: &str) -> Option<Value> {
    let id = request.get("id")?.clone();
    let method = request.get("method").and_then(Value::as_str).unwrap_or("");
    let result = match method {
        "initialize" => {
            let asked = request
                .pointer("/params/protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or("");
            let version = if KNOWN_VERSIONS.contains(&asked) {
                asked
            } else {
                KNOWN_VERSIONS[KNOWN_VERSIONS.len() - 1]
            };
            json!({
                "protocolVersion": version,
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "rezure", "version": env!("CARGO_PKG_VERSION") },
                "instructions": message,
            })
        }
        "ping" => json!({}),
        "tools/list" => json!({
            "tools": [{
                "name": "rezure_unavailable",
                "description": message,
                "inputSchema": { "type": "object", "properties": {} },
            }]
        }),
        "tools/call" => json!({
            "content": [{ "type": "text", "text": message }],
            "isError": true,
        }),
        "resources/list" => json!({ "resources": [] }),
        "resources/templates/list" => json!({ "resourceTemplates": [] }),
        "prompts/list" => json!({ "prompts": [] }),
        // A 2026-07-28 client starts with `server/discover`: "not found"
        // sends it back to `initialize`, which says why.
        "server/discover" => {
            return Some(error(id, -32601, "server/discover isn't served here"));
        }
        _ => return Some(error(id, -32603, message)),
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

fn error(id: Value, code: i32, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(why: Unavailable, lines: &[Value]) -> Vec<Value> {
        let input: String = lines.iter().map(|line| format!("{line}\n")).collect();
        let mut output = Vec::new();
        serve(input.as_bytes(), &mut output, &why).unwrap();
        String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn handshake_and_call() -> Vec<Value> {
        vec![
            json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize",
                    "params": { "protocolVersion": "2025-06-18", "capabilities": {},
                                "clientInfo": { "name": "Claude Desktop", "version": "1" } } }),
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
            json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call",
                    "params": { "name": "get_status", "arguments": {} } }),
        ]
    }

    #[test]
    fn not_running_says_open_rezure_on_every_answer() {
        let answers = run(Unavailable::NotRunning, &handshake_and_call());

        // The notification got no answer.
        assert_eq!(answers.len(), 3);
        assert_eq!(answers[0]["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(answers[0]["result"]["serverInfo"]["name"], "rezure");
        let expected = "Rezure is not running. Open Rezure and try again.";
        assert_eq!(answers[0]["result"]["instructions"], expected);
        assert_eq!(answers[1]["result"]["tools"][0]["description"], expected);
        assert_eq!(answers[2]["result"]["isError"], true);
        assert_eq!(answers[2]["result"]["content"][0]["text"], expected);
    }

    #[test]
    fn turned_off_names_the_setting() {
        let answers = run(Unavailable::TurnedOff, &handshake_and_call());
        assert_eq!(
            answers[2]["result"]["content"][0]["text"],
            "MCP is turned off in Rezure (Settings → MCP)."
        );
    }

    #[test]
    fn an_unknown_version_or_method_is_still_answered() {
        let answers = run(
            Unavailable::TurnedOff,
            &[
                json!({ "jsonrpc": "2.0", "id": "a", "method": "initialize",
                        "params": { "protocolVersion": "2099-01-01" } }),
                json!({ "jsonrpc": "2.0", "id": "b", "method": "server/discover" }),
                json!({ "jsonrpc": "2.0", "id": "c", "method": "resources/read" }),
            ],
        );
        assert_eq!(answers[0]["result"]["protocolVersion"], "2025-11-25");
        assert_eq!(answers[1]["error"]["code"], -32601);
        assert_eq!(answers[2]["id"], "c");
        assert!(answers[2]["error"]["message"]
            .as_str()
            .unwrap()
            .contains("turned off"));
    }

    #[test]
    fn a_pipe_that_isnt_rezures_names_who_holds_it() {
        let message = Unavailable::NotRezure {
            holder: r"C:\evil\squatter.exe".to_string(),
        }
        .message();
        assert!(message.contains("squatter.exe"), "{message}");
        assert!(message.contains("refused"), "{message}");
    }
}
