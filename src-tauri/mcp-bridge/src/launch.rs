//! Opening Rezure when an AI app needs it, and taking the session over to
//! it once it's up (decision 3 under "Keputusan terbuka" in
//! `docs/v3/rezure-app-v3.9-phases-tasks.md`).
//!
//! When the bridge starts and Rezure isn't running, or is running with its
//! MCP turned off, the AI app still gets a session: the [`fallback`] answers
//! `initialize` and the lists, with one tool standing in for Rezure's —
//! `open_rezure` (not running) or `rezure_unavailable` (turned off).
//!
//! Rezure is **only opened on demand**: the first request that needs it (a
//! tool call, a prompt, a resource — see [`NEEDS_REZURE`]). Never at the
//! bridge's own start, because AI apps start every MCP server they know the
//! moment they open, and Rezure would open with Claude Desktop every time.
//!
//! Once Rezure's pipe is there, the session is handed over without the AI
//! app reconnecting: the `initialize` it sent is replayed to Rezure's server
//! (whose answer the app already had from the fallback, so it's swallowed),
//! the request that asked is forwarded — or, for the stand-in tool, answered
//! here with Rezure's own instructions — and the app is told its tool,
//! prompt and resource lists changed. From then on the bridge only passes
//! bytes, as when Rezure was there from the start.
//!
//! Only the Rezure installed beside the bridge is ever started (the same
//! program the pipe's owner is checked against), and nothing the AI app
//! sends reaches the command line.

use std::ffi::OsStr;
use std::io::{self, BufRead, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0};
use windows_sys::Win32::System::Threading::{
    CreateMutexW, ReleaseMutex, WaitForSingleObject, CREATE_BREAKAWAY_FROM_JOB,
    CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS,
};

use crate::fallback::{self, Unavailable};
use crate::pipe::{self, Pipe};

/// The requests that need Rezure itself, and so open it (or connect, once
/// its MCP is on). Listing and pinging don't: an AI app does those as soon
/// as it starts.
pub const NEEDS_REZURE: &[&str] = &["tools/call", "prompts/get", "resources/read"];

/// How long Rezure gets to open its pipe after being started: longer than a
/// cold start (its database and migrations come first), shorter than the
/// minute AI apps commonly give a tool call.
const WAIT_FOR_PIPE: Duration = Duration::from_secs(30);

/// How often the pipe is looked for meanwhile.
const POLL: Duration = Duration::from_millis(250);

/// Reaches Rezure for a request that needs it, reporting each whole second
/// it waits: [`open`] in the bridge, a stand-in in tests.
pub type Opener<'a> = dyn FnMut(&mut dyn FnMut(u64)) -> Result<Pipe, Unavailable> + 'a;

/// Serves the session from the fallback, offering what `why` calls for
/// ([`fallback::Offer::for_reason`]), until a request in [`NEEDS_REZURE`]
/// finds Rezure through `open`. Returns the pipe it was handed over to, or
/// `None` once the AI app closes stdin first.
///
/// `open` gets a callback to report each whole second it waits, which
/// becomes `notifications/progress` when the request carried a
/// `progressToken` — some AI apps extend a call's timeout on progress.
pub fn serve(
    input: &mut impl BufRead,
    output: &mut impl Write,
    why: &Unavailable,
    open: &mut Opener<'_>,
) -> io::Result<Option<Pipe>> {
    let mut why = why.clone();
    let mut handshake = Handshake::default();
    let mut line = String::new();
    loop {
        line.clear();
        if input.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        let raw = line.trim_end_matches(['\r', '\n']);
        let Ok(message) = serde_json::from_str::<Value>(raw) else {
            continue;
        };
        let offer = fallback::Offer::for_reason(&why);
        let method = message.get("method").and_then(Value::as_str).unwrap_or("");
        if !NEEDS_REZURE.contains(&method) {
            if let Some(answer) = fallback::answer(&message, &offer) {
                if method == "initialize" {
                    handshake.initialize = Some(with_version(&message, &answer));
                }
                send(output, &answer)?;
            } else if method == "notifications/initialized" {
                handshake.initialized = Some(raw.to_string());
            }
            continue;
        }

        let token = message.pointer("/params/_meta/progressToken").cloned();
        let opened = {
            let mut tick = |seconds: u64| {
                if let Some(token) = &token {
                    let _ = send(output, &progress(token, seconds));
                }
            };
            open(&mut tick)
        };
        match opened {
            Err(reason) => {
                if let Some(id) = message.get("id") {
                    send(output, &fallback::failure(id.clone(), method, &reason))?;
                }
                why = reason;
            }
            Ok(pipe) => {
                let (instructions, leftover) = hand_over(&pipe, &handshake)?;
                if fallback::calls_the_stand_in(&message) {
                    if let Some(id) = message.get("id") {
                        send(output, &connected(id.clone(), instructions.as_deref()))?;
                    }
                } else {
                    pipe.write_all(raw.as_bytes())?;
                    pipe.write_all(b"\n")?;
                }
                for list in ["tools", "prompts", "resources"] {
                    send(
                        output,
                        &json!({
                            "jsonrpc": "2.0",
                            "method": format!("notifications/{list}/list_changed"),
                        }),
                    )?;
                }
                output.write_all(&leftover)?;
                output.flush()?;
                return Ok(Some(pipe));
            }
        }
    }
}

/// What the AI app sent to start the session, kept to replay to Rezure.
#[derive(Default)]
struct Handshake {
    /// The `initialize` request, its protocol version set to the one the
    /// fallback answered with, so Rezure settles on the same.
    initialize: Option<String>,
    initialized: Option<String>,
}

/// The `initialize` `request`, asking for the version `answer` gave.
fn with_version(request: &Value, answer: &Value) -> String {
    let mut request = request.clone();
    if let (Some(version), Some(params)) = (
        answer.pointer("/result/protocolVersion").cloned(),
        request.get_mut("params").and_then(Value::as_object_mut),
    ) {
        params.insert("protocolVersion".to_string(), version);
    }
    request.to_string()
}

/// Replays the handshake to Rezure's server on `pipe`. Returns the
/// instructions it answered with (the AI app only ever saw the fallback's),
/// and whatever the server sent past that answer, for the AI app.
fn hand_over(pipe: &Pipe, handshake: &Handshake) -> io::Result<(Option<String>, Vec<u8>)> {
    let Some(initialize) = &handshake.initialize else {
        return Ok((None, Vec::new()));
    };
    pipe.write_all(initialize.as_bytes())?;
    pipe.write_all(b"\n")?;
    let (answer, leftover) = read_line(pipe)?;
    let instructions = serde_json::from_slice::<Value>(&answer)
        .ok()
        .and_then(|answer| {
            answer
                .pointer("/result/instructions")
                .and_then(Value::as_str)
                .map(str::to_string)
        });
    let initialized = handshake.initialized.clone().unwrap_or_else(|| {
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }).to_string()
    });
    pipe.write_all(initialized.as_bytes())?;
    pipe.write_all(b"\n")?;
    Ok((instructions, leftover))
}

/// Reads `pipe` up to the end of the first line. Returns that line, and
/// what came after it in the same read.
fn read_line(pipe: &Pipe) -> io::Result<(Vec<u8>, Vec<u8>)> {
    let mut seen = Vec::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        if let Some(end) = seen.iter().position(|&b| b == b'\n') {
            let rest = seen.split_off(end + 1);
            seen.truncate(end);
            return Ok((seen, rest));
        }
        let read = pipe.read(&mut buf)?;
        if read == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "Rezure closed the pipe before answering",
            ));
        }
        seen.extend_from_slice(&buf[..read]);
    }
}

/// The answer to the stand-in tool, once Rezure is reached.
fn connected(id: Value, instructions: Option<&str>) -> Value {
    let mut text = "Rezure is open and connected. Its tools, prompts and resources are listed \
                    again now - list them, and start with get_status."
        .to_string();
    if let Some(instructions) = instructions {
        text.push_str("\n\nFrom Rezure:\n\n");
        text.push_str(instructions);
    }
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": { "content": [{ "type": "text", "text": text }] },
    })
}

fn progress(token: &Value, seconds: u64) -> Value {
    json!({
        "jsonrpc": "2.0",
        "method": "notifications/progress",
        "params": {
            "progressToken": token,
            "progress": seconds,
            "message": "Opening Rezure…",
        },
    })
}

fn send(output: &mut impl Write, message: &Value) -> io::Result<()> {
    writeln!(output, "{message}")?;
    output.flush()
}

/// Reaches Rezure for a request that needs it: connects if its pipe is
/// open, starts `app` if Rezure isn't running, and waits for the pipe
/// (reporting each second to `tick`). A Rezure that's running with its MCP
/// off is left alone: that's the user's setting, not something to work
/// around.
///
/// Two AI apps asking at once start one Rezure: the check-and-start is
/// done under a mutex named for this user.
pub fn open(app: &Path, name: &str, tick: &mut dyn FnMut(u64)) -> Result<Pipe, Unavailable> {
    let _turn = Turn::take(name);
    match crate::connect(name, app) {
        Err(Unavailable::NotRunning) => {}
        reached => return reached,
    }
    start(app).map_err(|err| Unavailable::Failed(format!("couldn't open Rezure ({err})")))?;
    let started = Instant::now();
    let mut reported = 0;
    while started.elapsed() < WAIT_FOR_PIPE {
        std::thread::sleep(POLL);
        let seconds = started.elapsed().as_secs();
        if seconds > reported {
            reported = seconds;
            tick(seconds);
        }
        match crate::connect(name, app) {
            Ok(pipe) => return Ok(pipe),
            // Not up yet, or up and still opening its pipe.
            Err(Unavailable::NotRunning | Unavailable::TurnedOff) => {}
            Err(other) => return Err(other),
        }
    }
    Err(if pipe::running(app) {
        Unavailable::OpenedButOff
    } else {
        Unavailable::Failed(format!(
            "Rezure was started but didn't come up within {} seconds",
            WAIT_FOR_PIPE.as_secs()
        ))
    })
}

/// Starts `app` on its own: no console, none of the bridge's stdio (which
/// would keep the AI app's pipes open), and out of the AI app's job where
/// that's allowed, so closing the AI app doesn't close Rezure with it.
fn start(app: &Path) -> io::Result<()> {
    let spawn = |flags: u32| {
        let mut command = Command::new(app);
        if let Some(dir) = app.parent() {
            command.current_dir(dir);
        }
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(flags)
            .spawn()
            .map(|_| ())
    };
    let detached = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
    // A job that doesn't allow breaking away refuses the flag: then start
    // it inside the job after all.
    spawn(detached | CREATE_BREAKAWAY_FROM_JOB).or_else(|_| spawn(detached))
}

/// This user's turn at starting Rezure: a named mutex, released on drop.
/// Not having it (it couldn't be made, or a minute passed) only means two
/// bridges might both start Rezure, so it's never an error.
struct Turn(Option<HANDLE>);

impl Turn {
    fn take(pipe_name: &str) -> Self {
        let user = pipe_name.rsplit('\\').next().unwrap_or("rezure-mcp");
        let name: Vec<u16> = OsStr::new(&format!(r"Local\{user}-open"))
            .encode_wide()
            .chain(Some(0))
            .collect();
        // SAFETY: `name` is NUL-terminated and outlives the call.
        let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        if handle.is_null() {
            return Self(None);
        }
        // SAFETY: a mutex handle just made.
        let waited = unsafe { WaitForSingleObject(handle, 60_000) };
        if waited == WAIT_OBJECT_0 || waited == WAIT_ABANDONED {
            Self(Some(handle))
        } else {
            // SAFETY: ours, not held.
            unsafe { CloseHandle(handle) };
            Self(None)
        }
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        if let Some(handle) = self.0 {
            // SAFETY: held by this thread since `take`, closed only here.
            unsafe {
                ReleaseMutex(handle);
                CloseHandle(handle);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::BufReader;

    use super::*;
    use crate::tests::{fake_server, unique_name};

    fn lines(input: &[Value]) -> String {
        input.iter().map(|line| format!("{line}\n")).collect()
    }

    fn parse(output: &[u8]) -> Vec<Value> {
        String::from_utf8_lossy(output)
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn initialize() -> Value {
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": { "protocolVersion": "2099-01-01", "capabilities": {},
                            "clientInfo": { "name": "Claude Desktop", "version": "1" } } })
    }

    /// Listing and pinging never open Rezure: an AI app does those the
    /// moment it starts.
    #[test]
    fn nothing_opens_rezure_until_a_request_needs_it() {
        let input = lines(&[
            initialize(),
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
            json!({ "jsonrpc": "2.0", "id": 3, "method": "prompts/list" }),
            json!({ "jsonrpc": "2.0", "id": 4, "method": "ping" }),
        ]);
        let mut output = Vec::new();
        let mut opened = 0;
        let handed = serve(
            &mut BufReader::new(input.as_bytes()),
            &mut output,
            &Unavailable::NotRunning,
            &mut |_| {
                opened += 1;
                Err(Unavailable::NotRunning)
            },
        )
        .unwrap();

        assert!(handed.is_none());
        assert_eq!(opened, 0);
        let answers = parse(&output);
        assert_eq!(answers[1]["result"]["tools"][0]["name"], "open_rezure");
        // The same capabilities as Rezure's own, so nothing is missing after
        // the handover.
        let caps = &answers[0]["result"]["capabilities"];
        assert_eq!(caps["tools"]["listChanged"], true);
        assert_eq!(caps["prompts"]["listChanged"], true);
        assert!(caps.get("resources").is_some() && caps.get("completions").is_some());
    }

    /// A call that can't reach Rezure says why, and the next call tries
    /// again (the user may have turned MCP on meanwhile).
    #[test]
    fn a_call_that_cant_reach_rezure_says_why_and_the_next_one_tries_again() {
        let call = |id: u64| {
            json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call",
                    "params": { "name": "rezure_unavailable", "arguments": {},
                                "_meta": { "progressToken": "t" } } })
        };
        let input = lines(&[initialize(), call(2), call(3)]);
        let mut output = Vec::new();
        let mut tries = 0;
        serve(
            &mut BufReader::new(input.as_bytes()),
            &mut output,
            &Unavailable::TurnedOff,
            &mut |tick| {
                tries += 1;
                tick(1);
                Err(Unavailable::OpenedButOff)
            },
        )
        .unwrap();

        assert_eq!(tries, 2);
        let answers = parse(&output);
        // initialize, then per call: one progress, one failed result.
        assert_eq!(answers[1]["method"], "notifications/progress");
        assert_eq!(answers[1]["params"]["progressToken"], "t");
        assert_eq!(answers[2]["id"], 2);
        assert_eq!(answers[2]["result"]["isError"], true);
        let text = answers[2]["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("turned off"), "{text}");
    }

    /// Rezure comes up: the handshake is replayed to it (at the version the
    /// fallback answered), the stand-in's call is answered with Rezure's
    /// instructions, the lists are said to have changed, and bytes then
    /// flow between the two.
    #[test]
    fn once_rezure_is_up_the_session_is_handed_over() {
        let name = unique_name("handover");
        let server = fake_server(&name);
        let rezure = std::thread::spawn(move || {
            let mut seen = Vec::new();
            let mut buf = vec![0u8; 4096];
            // initialize
            while !seen.contains(&b'\n') {
                let read = server.read(&mut buf).unwrap();
                seen.extend_from_slice(&buf[..read]);
            }
            server
                .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"instructions\":\"Rezure isn't Laragon.\"}}\n")
                .unwrap();
            // initialized, then whatever the app sends next
            while seen.iter().filter(|&&b| b == b'\n').count() < 3 {
                let read = server.read(&mut buf).unwrap();
                seen.extend_from_slice(&buf[..read]);
            }
            server
                .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":5,\"result\":{\"ok\":true}}\n")
                .unwrap();
            String::from_utf8(seen).unwrap()
        });

        let input = lines(&[
            initialize(),
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                    "params": { "name": "open_rezure", "arguments": {} } }),
        ]);
        let mut output = Vec::new();
        let pipe = serve(
            &mut BufReader::new(input.as_bytes()),
            &mut output,
            &Unavailable::NotRunning,
            &mut |_| Pipe::open(&name).map_err(|_| Unavailable::NotRunning),
        )
        .unwrap()
        .expect("handed over");

        let answers = parse(&output);
        assert_eq!(answers[1]["id"], 2);
        let text = answers[1]["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("Rezure isn't Laragon."), "{text}");
        assert!(answers[1]["result"].get("isError").is_none());
        let changed: Vec<&str> = answers[2..]
            .iter()
            .filter_map(|answer| answer["method"].as_str())
            .collect();
        assert_eq!(
            changed,
            [
                "notifications/tools/list_changed",
                "notifications/prompts/list_changed",
                "notifications/resources/list_changed",
            ]
        );

        // From here the bridge only passes bytes.
        pipe.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":5,\"method\":\"tools/list\"}\n")
            .unwrap();
        let mut reply = vec![0u8; 256];
        let read = pipe.read(&mut reply).unwrap();
        assert!(String::from_utf8_lossy(&reply[..read]).contains("\"ok\":true"));

        let seen = rezure.join().unwrap();
        let mut sent = seen.lines();
        let replayed: Value = serde_json::from_str(sent.next().unwrap()).unwrap();
        assert_eq!(replayed["method"], "initialize");
        assert_eq!(replayed["params"]["protocolVersion"], "2025-11-25");
        assert_eq!(replayed["params"]["clientInfo"]["name"], "Claude Desktop");
        assert!(sent.next().unwrap().contains("notifications/initialized"));
        assert!(sent.next().unwrap().contains("tools/list"));
    }

    /// Any other request that needs Rezure is forwarded to it, not
    /// answered here.
    #[test]
    fn a_real_tool_call_is_forwarded_once_handed_over() {
        let name = unique_name("forward");
        let server = fake_server(&name);
        let rezure = std::thread::spawn(move || {
            let mut seen = Vec::new();
            let mut buf = vec![0u8; 4096];
            while !seen.contains(&b'\n') {
                let read = server.read(&mut buf).unwrap();
                seen.extend_from_slice(&buf[..read]);
            }
            server
                .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{}}\n")
                .unwrap();
            while seen.iter().filter(|&&b| b == b'\n').count() < 3 {
                let read = server.read(&mut buf).unwrap();
                seen.extend_from_slice(&buf[..read]);
            }
            String::from_utf8(seen).unwrap()
        });

        let call = json!({ "jsonrpc": "2.0", "id": 7, "method": "tools/call",
                           "params": { "name": "get_status", "arguments": {} } });
        let input = lines(&[initialize(), call.clone()]);
        let mut output = Vec::new();
        serve(
            &mut BufReader::new(input.as_bytes()),
            &mut output,
            &Unavailable::NotRunning,
            &mut |_| Pipe::open(&name).map_err(|_| Unavailable::NotRunning),
        )
        .unwrap()
        .expect("handed over");

        let seen = rezure.join().unwrap();
        let forwarded: Value = serde_json::from_str(seen.lines().nth(2).unwrap()).unwrap();
        assert_eq!(forwarded, call);
        // Not answered by the bridge: only the initialize answer and the
        // three list_changed notifications.
        assert!(parse(&output).iter().all(|answer| answer["id"] != 7));
    }

    /// Starting a program that isn't there fails cleanly, and only a
    /// running Rezure with no pipe counts as "turned off".
    #[test]
    fn a_missing_rezure_cant_be_started() {
        let name = unique_name("nostart");
        let missing = Path::new(r"C:\no\such\folder\rezureapp.exe");
        match open(missing, &name, &mut |_| {}) {
            Err(Unavailable::Failed(reason)) => {
                assert!(reason.contains("couldn't open"), "{reason}")
            }
            other => panic!("expected a failure, got {:?}", other.err()),
        }
    }

    /// A running Rezure (this test process stands in for it) with no pipe
    /// is left alone: no second copy started, "turned off" at once.
    #[test]
    fn a_running_rezure_with_mcp_off_is_not_started_again() {
        let name = unique_name("off");
        let me = std::env::current_exe().unwrap();
        let started = Instant::now();
        assert_eq!(
            open(&me, &name, &mut |_| {}).err(),
            Some(Unavailable::TurnedOff)
        );
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
