//! What the bridge answers when it can't reach Rezure: a tiny MCP server
//! whose every answer says why, so the AI app shows the user something
//! they can act on instead of "server failed to start".
//!
//! The one part of the bridge that understands MCP, and kept that small on
//! purpose: it answers `initialize`, `ping` and the list methods, lists one
//! tool whose description is the reason, and fails every call with it.
//!
//! [`serve`] is the dead end (the pipe is someone else's, or broken).
//! When Rezure is only closed or has its MCP off, `launch` serves the same
//! answers instead, through [`answer`] with an [`Offer`] that can be handed
//! over to Rezure once it's reached.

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
    /// Rezure was opened for the AI app, but its MCP is turned off.
    OpenedButOff,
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
            Unavailable::OpenedButOff => "Rezure is open now, but its MCP is turned off. The user \
                                          can turn it on in Settings → MCP."
                .to_string(),
        }
    }
}

/// The tool that opens Rezure when it isn't running (`launch`).
pub const OPEN_TOOL: &str = "open_rezure";

/// The tool that says why Rezure can't be reached otherwise.
pub const UNAVAILABLE_TOOL: &str = "rezure_unavailable";

/// What the fallback offers in Rezure's place: one tool, and the sentence
/// every answer carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub tool: &'static str,
    pub message: String,
    /// The session may be handed over to Rezure (`launch`): claim Rezure's
    /// own capabilities from the start, since an AI app only learns them at
    /// `initialize`.
    pub hands_over: bool,
}

impl Offer {
    /// A dead end: says why, and nothing more can come of it.
    fn dead_end(why: &Unavailable) -> Self {
        Self {
            tool: UNAVAILABLE_TOOL,
            message: why.message(),
            hands_over: false,
        }
    }

    /// What stands in for Rezure until it's reached (`launch`): a tool that
    /// opens it when it isn't running, or one that connects once the reason
    /// is dealt with.
    pub fn for_reason(why: &Unavailable) -> Self {
        match why {
            Unavailable::NotRunning => Self {
                tool: OPEN_TOOL,
                message: "Rezure (the local development environment: services, PHP, databases, \
                          projects) isn't running. Call open_rezure to open it; its own tools \
                          are listed once it's up."
                    .to_string(),
                hands_over: true,
            },
            other => Self {
                tool: UNAVAILABLE_TOOL,
                message: format!(
                    "{} Once that's done, call rezure_unavailable (or any of Rezure's tools) to \
                     connect.",
                    other.message()
                ),
                hands_over: true,
            },
        }
    }
}

/// Whether `request` calls the fallback's own tool rather than one of
/// Rezure's.
pub fn calls_the_stand_in(request: &Value) -> bool {
    request.get("method").and_then(Value::as_str) == Some("tools/call")
        && matches!(
            request.pointer("/params/name").and_then(Value::as_str),
            Some(OPEN_TOOL | UNAVAILABLE_TOOL)
        )
}

/// The answer to a `method` request (`id`) that needed Rezure and couldn't
/// reach it: a failed tool result for a call, an error otherwise.
pub fn failure(id: Value, method: &str, why: &Unavailable) -> Value {
    let message = Offer::for_reason(why).message;
    if method == "tools/call" {
        json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": { "content": [{ "type": "text", "text": message }], "isError": true },
        })
    } else {
        error(id, -32603, &message)
    }
}

/// The protocol versions answered with `initialize`. A client asking for
/// another gets the newest of these.
const KNOWN_VERSIONS: &[&str] = &["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];

/// Answers `input` (one JSON-RPC message per line) on `output` until input
/// ends, every answer saying `why`.
pub fn serve(input: impl BufRead, mut output: impl Write, why: &Unavailable) -> io::Result<()> {
    let offer = Offer::dead_end(why);
    for line in input.lines() {
        let line = line?;
        let Ok(request) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if let Some(response) = answer(&request, &offer) {
            writeln!(output, "{response}")?;
            output.flush()?;
        }
    }
    Ok(())
}

/// The answer to one message, offering `offer`, or `None` for a
/// notification (no `id`).
pub fn answer(request: &Value, offer: &Offer) -> Option<Value> {
    let message = offer.message.as_str();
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
            // Rezure's own (`services::mcp::server`), when the session may
            // become Rezure's; resources also say their list changes, for
            // the one notification sent at the handover.
            let capabilities = if offer.hands_over {
                json!({
                    "completions": {},
                    "tools": { "listChanged": true },
                    "prompts": { "listChanged": true },
                    "resources": { "subscribe": true, "listChanged": true },
                })
            } else {
                json!({ "tools": {} })
            };
            json!({
                "protocolVersion": version,
                "capabilities": capabilities,
                "serverInfo": { "name": "rezure", "version": env!("CARGO_PKG_VERSION") },
                "instructions": message,
            })
        }
        "ping" => json!({}),
        "tools/list" => json!({
            "tools": [{
                "name": offer.tool,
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

    /// Until Rezure is reached, the stand-in tool is the way in: open it,
    /// or connect once its MCP is on.
    #[test]
    fn the_stand_in_opens_rezure_or_connects_to_it() {
        let open = Offer::for_reason(&Unavailable::NotRunning);
        assert_eq!(open.tool, OPEN_TOOL);
        assert!(open.hands_over);
        let off = Offer::for_reason(&Unavailable::TurnedOff);
        assert_eq!(off.tool, UNAVAILABLE_TOOL);
        assert!(off.message.contains("Settings → MCP"), "{}", off.message);
        assert!(off.message.contains("to connect"), "{}", off.message);

        let call = |name: &str| {
            json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                    "params": { "name": name } })
        };
        assert!(calls_the_stand_in(&call(OPEN_TOOL)));
        assert!(calls_the_stand_in(&call(UNAVAILABLE_TOOL)));
        assert!(!calls_the_stand_in(&call("get_status")));

        let failed = failure(json!(9), "prompts/get", &Unavailable::OpenedButOff);
        assert_eq!(failed["error"]["code"], -32603);
        assert!(failed["error"]["message"]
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
