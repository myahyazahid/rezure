//! The named pipe AI apps reach Rezure through: `\\.\pipe\rezure-mcp-<user>`,
//! open only while the access level isn't `Off` (TahapMCP-04).
//!
//! An AI app starts `rezure-mcp.exe` (the bridge, TahapMCP-05), which
//! connects here and passes bytes both ways. Each connection is one MCP
//! session, served by `server::serve`; several can be open at once.
//!
//! Why a pipe and not a port on localhost: any process can reach a port,
//! and so can a browser through DNS rebinding, which would need a token and
//! `Origin` checks. A pipe carries Windows' own permissions instead:
//!
//! - its DACL lets **only the current user** open it ([`UserOnly`]);
//! - remote clients are refused (`reject_remote_clients`);
//! - the first instance is created with `FILE_FLAG_FIRST_PIPE_INSTANCE`, so
//!   if another process got the name first, Rezure refuses to serve rather
//!   than share a name someone else owns.
//!
//! Whether the pipe is open, and why not when it should be, is kept in
//! [`PipeHealth`] for Settings → MCP: a release build has no log file, so
//! that's the one place a user sees "another process holds the name"
//! (TahapMCP-14, open decision 4).

use std::ffi::c_void;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use tokio_util::sync::CancellationToken;
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};

use super::jobs::Jobs;
use super::{server, Level};
use crate::services::ctx::Ctx;
use crate::utils::private_file::current_user_sid;
use crate::utils::sync::lock;

/// Sent (without a payload) whenever the pipe opens, closes or fails to.
pub const CHANGED_EVENT: &str = "mcp://pipe";

/// The pipe as Settings → MCP shows it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PipeStatus {
    /// AI apps can connect right now.
    pub open: bool,
    /// Why it isn't open although the level says it should be, in words
    /// for the user. Cleared once it opens, or the level goes to `Off`.
    pub error: Option<String>,
    /// When that happened, in milliseconds since the Unix epoch.
    pub failed_at: Option<u64>,
}

/// Where [`PipeStatus`] is kept. A cheap handle (it travels in `ctx.mcp`).
#[derive(Clone, Default)]
pub struct PipeHealth(Arc<Mutex<PipeStatus>>);

impl PipeHealth {
    pub fn new() -> Self {
        Self::default()
    }

    /// The pipe as it is now.
    pub fn get(&self) -> PipeStatus {
        lock(&self.0).clone()
    }

    /// It opened: any earlier failure is over.
    fn opened(&self, ctx: &Ctx) {
        self.change(
            ctx,
            PipeStatus {
                open: true,
                error: None,
                failed_at: None,
            },
        );
    }

    /// It closed because the level went to `Off`: nothing is wrong.
    fn closed(&self, ctx: &Ctx) {
        self.change(ctx, PipeStatus::default());
    }

    /// It couldn't open, or stopped taking connections: `error` says why.
    fn failed(&self, ctx: &Ctx, error: String) {
        log::warn!("MCP pipe: {error}");
        self.change(
            ctx,
            PipeStatus {
                open: false,
                error: Some(error),
                failed_at: Some(now_ms()),
            },
        );
    }

    fn change(&self, ctx: &Ctx, next: PipeStatus) {
        let changed = {
            let mut current = lock(&self.0);
            let changed = *current != next;
            *current = next;
            changed
        };
        if changed {
            ctx.emit(CHANGED_EVENT, &());
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

/// The pipe's name for the user `username`: `\\.\pipe\rezure-mcp-<user>`,
/// with anything but letters, digits, `.`, `_` and `-` in the name turned
/// into `-` (a Windows user name can hold spaces and more). The bridge
/// builds the same name; keep the two in step.
pub fn pipe_name_for(username: &str) -> String {
    let user: String = username
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let user = if user.is_empty() {
        "user".to_string()
    } else {
        user
    };
    format!(r"\\.\pipe\rezure-mcp-{user}")
}

/// The pipe's name for the user Rezure runs as.
pub fn pipe_name() -> String {
    pipe_name_for(&std::env::var("USERNAME").unwrap_or_default())
}

/// A security descriptor granting the current user, and no one else, full
/// access: what every instance of the pipe is created with.
struct UserOnly(PSECURITY_DESCRIPTOR);

// SAFETY: the descriptor is built once, never written to afterwards, and
// only read by `CreateNamedPipeW`; it's freed exactly once, on drop.
unsafe impl Send for UserOnly {}
unsafe impl Sync for UserOnly {}

impl UserOnly {
    fn new() -> io::Result<Self> {
        // D:P — a protected DACL, nothing inherited; one ACE: generic all,
        // for the current user's SID.
        let sddl: Vec<u16> = format!("D:P(A;;GA;;;{})", current_user_sid()?)
            .encode_utf16()
            .chain(Some(0))
            .collect();
        let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: `sddl` is NUL-terminated UTF-16 that outlives the call;
        // `descriptor` is only kept when the call succeeded, and is freed
        // with `LocalFree` as the API requires (see `Drop`).
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(descriptor))
    }

    /// One instance of the pipe `name`, with this descriptor.
    fn create(&self, name: &str, first: bool) -> io::Result<NamedPipeServer> {
        let mut attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.0,
            bInheritHandle: 0,
        };
        // SAFETY: `attributes` and the descriptor it points to are valid
        // for the duration of the call, which copies what it needs.
        unsafe {
            ServerOptions::new()
                .first_pipe_instance(first)
                .reject_remote_clients(true)
                .create_with_security_attributes_raw(
                    name,
                    (&mut attributes as *mut SECURITY_ATTRIBUTES).cast::<c_void>(),
                )
        }
    }
}

impl Drop for UserOnly {
    fn drop(&mut self) {
        // SAFETY: allocated by `ConvertStringSecurityDescriptorToSecurityDescriptorW`
        // and freed nowhere else.
        unsafe {
            LocalFree(self.0.cast());
        }
    }
}

/// Follows the access level for as long as Rezure runs: the pipe is open
/// while it isn't `Off`, and closed (no instance left, so the name is gone)
/// while it is. Started once, at startup.
pub async fn run(ctx: Ctx) {
    run_on(ctx, pipe_name()).await;
}

/// [`run`], on the pipe `name`.
async fn run_on(ctx: Ctx, name: String) {
    // One job list for as long as Rezure runs: a job outlives the session
    // that started it (an AI app reconnecting can still `get_job`), and the
    // pipe closing and reopening.
    let jobs = Jobs::new();
    let mut levels = ctx.mcp.subscribe();
    loop {
        if *levels.borrow_and_update() == Level::Off {
            if levels.changed().await.is_err() {
                return;
            }
            continue;
        }
        let stop = CancellationToken::new();
        let listener = tokio::spawn(listen(
            ctx.clone(),
            jobs.clone(),
            name.clone(),
            stop.clone(),
        ));
        // Open until the level goes to `Off` (a change between other levels
        // leaves the pipe as it is; each session re-lists its tools).
        let closed = loop {
            if levels.changed().await.is_err() {
                break true;
            }
            if *levels.borrow_and_update() == Level::Off {
                break false;
            }
        };
        stop.cancel();
        let _ = listener.await;
        if closed {
            return;
        }
        // Off: a failure to open is no longer something to fix.
        ctx.mcp.pipe.closed(&ctx);
    }
}

/// Serves connections on the pipe `name` until `stop` is cancelled, each
/// in a task of its own. Sessions close themselves when the level goes to
/// `Off` (see `server::serve`).
async fn listen(ctx: Ctx, jobs: Jobs, name: String, stop: CancellationToken) {
    let health = &ctx.mcp.pipe;
    let security = match UserOnly::new() {
        Ok(security) => security,
        Err(err) => {
            health.failed(
                &ctx,
                format!(
                    "The pipe AI apps connect through couldn't be opened: its permissions \
                     couldn't be set up ({err})."
                ),
            );
            return;
        }
    };
    let mut waiting = match security.create(&name, true) {
        Ok(pipe) => pipe,
        Err(err) => {
            health.failed(
                &ctx,
                format!(
                    "The pipe AI apps connect through ({name}) couldn't be opened: {err}. \
                     Another program may already hold that name - close it (or restart \
                     Windows), then turn MCP off and on again."
                ),
            );
            return;
        }
    };
    health.opened(&ctx);
    log::info!("MCP pipe open: {name}");
    loop {
        tokio::select! {
            _ = stop.cancelled() => break,
            connected = waiting.connect() => {
                if let Err(err) = &connected {
                    log::warn!("MCP pipe connection failed: {err}");
                }
                // The next instance before handing this one over, so a
                // second client never finds the name missing.
                let next = match security.create(&name, false) {
                    Ok(next) => next,
                    Err(err) => {
                        health.failed(
                            &ctx,
                            format!(
                                "The pipe AI apps connect through ({name}) stopped taking new \
                                 connections: {err}. Turn MCP off and on again."
                            ),
                        );
                        return;
                    }
                };
                let connection = std::mem::replace(&mut waiting, next);
                if connected.is_ok() {
                    tokio::spawn(server::serve(
                        ctx.clone(),
                        jobs.clone(),
                        connection,
                        stop.child_token(),
                    ));
                }
            }
        }
    }
    health.closed(&ctx);
    log::info!("MCP pipe closed: {name}");
}

#[cfg(test)]
mod tests {
    use tokio::net::windows::named_pipe::ClientOptions;

    use super::*;

    #[test]
    fn the_name_is_per_user_and_safe() {
        assert_eq!(pipe_name_for("yahya"), r"\\.\pipe\rezure-mcp-yahya");
        assert_eq!(
            pipe_name_for("- LENOVO -"),
            r"\\.\pipe\rezure-mcp---LENOVO--"
        );
        assert_eq!(pipe_name_for(r"a\b"), r"\\.\pipe\rezure-mcp-a-b");
        assert_eq!(pipe_name_for(""), r"\\.\pipe\rezure-mcp-user");
    }

    fn unique_name(tag: &str) -> String {
        format!(r"\\.\pipe\rezure-mcp-test-{tag}-{}", uuid::Uuid::new_v4())
    }

    /// The current user can open the pipe, and a second "first instance" —
    /// someone squatting on the name — is refused.
    #[tokio::test]
    async fn the_owner_can_connect_and_a_squatter_is_refused() {
        let name = unique_name("owner");
        let security = UserOnly::new().unwrap();
        let server = security.create(&name, true).unwrap();

        let client = ClientOptions::new().open(&name).unwrap();
        server.connect().await.unwrap();
        drop(client);

        assert!(security.create(&name, true).is_err());
    }

    /// Rezure won't serve under a name another process created first.
    #[tokio::test]
    async fn a_name_taken_first_by_someone_else_isnt_served() {
        let name = unique_name("taken");
        let _squatter = ServerOptions::new()
            .first_pipe_instance(true)
            .create(&name)
            .unwrap();

        let security = UserOnly::new().unwrap();
        assert!(security.create(&name, true).is_err());
    }

    /// Whether a client can open the pipe `name` right now, retrying for a
    /// moment while the listener gets there.
    async fn reachable(name: &str) -> bool {
        for _ in 0..50 {
            if ClientOptions::new().open(name).is_ok() {
                return true;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        false
    }

    /// The pipe exists exactly while the level isn't Off: not at first,
    /// once the user picks a level, and gone again at Off.
    #[tokio::test]
    async fn the_pipe_opens_and_closes_with_the_level() {
        use crate::services::activity::Actor;
        use crate::services::{mcp, ServiceManager};

        let (ctx, _) = Ctx::for_test(ServiceManager::new(Vec::new()));
        let name = unique_name("level");
        let runtime = tokio::spawn(run_on(ctx.clone(), name.clone()));

        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(ClientOptions::new().open(&name).is_err(), "open while off");

        assert_eq!(ctx.mcp.pipe.get(), PipeStatus::default());

        mcp::set_access(&ctx, Level::ReadOnly, Actor::Ui).unwrap();
        assert!(reachable(&name).await, "not open at read-only");
        assert!(ctx.mcp.pipe.get().open, "Settings must say it's open");

        mcp::set_access(&ctx, Level::Off, Actor::Ui).unwrap();
        let mut gone = false;
        for _ in 0..50 {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            if ClientOptions::new().open(&name).is_err() {
                gone = true;
                break;
            }
        }
        assert!(gone, "still open after off");
        until(|| !ctx.mcp.pipe.get().open).await;
        assert_eq!(ctx.mcp.pipe.get(), PipeStatus::default());
        runtime.abort();
    }

    /// A name another process took first is shown in Settings → MCP (a
    /// release build has no log), told to the window, and cleared at Off.
    #[tokio::test]
    async fn a_pipe_that_cant_open_says_why_until_mcp_is_turned_off() {
        use crate::services::activity::Actor;
        use crate::services::{mcp, ServiceManager};

        let (ctx, sink) = Ctx::for_test(ServiceManager::new(Vec::new()));
        let name = unique_name("squatted");
        let _squatter = ServerOptions::new()
            .first_pipe_instance(true)
            .create(&name)
            .unwrap();
        let runtime = tokio::spawn(run_on(ctx.clone(), name.clone()));

        mcp::set_access(&ctx, Level::Full, Actor::Ui).unwrap();
        until(|| ctx.mcp.pipe.get().error.is_some()).await;
        let status = ctx.mcp.pipe.get();
        assert!(!status.open);
        assert!(status.failed_at.is_some());
        let error = status.error.unwrap_or_default();
        assert!(error.contains(&name), "{error}");
        assert!(error.contains("Another program"), "{error}");
        assert!(
            mcp::status(&ctx).pipe.error.is_some(),
            "McpStatus carries it"
        );
        assert!(sink
            .emitted()
            .iter()
            .any(|(event, _)| event == CHANGED_EVENT));

        mcp::set_access(&ctx, Level::Off, Actor::Ui).unwrap();
        until(|| ctx.mcp.pipe.get().error.is_none()).await;
        assert_eq!(ctx.mcp.pipe.get(), PipeStatus::default());
        runtime.abort();
    }

    /// Waits up to a second for `done`.
    async fn until(done: impl Fn() -> bool) {
        for _ in 0..50 {
            if done() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    /// The real bridge (`rezure-mcp.exe`) against the real server: started
    /// as an AI app would, it hands an `initialize` through the pipe and
    /// brings Rezure's answer back. A made-up user name keeps it off the
    /// pipe of a Rezure running on this machine, and the debug-only
    /// `REZURE_MCP_APP_EXE` tells the bridge this test process is the
    /// Rezure to trust. Needs the bridge built first. Run with
    /// `cargo build -p rezure-mcp; cargo test --lib services::mcp::pipe::tests::the_bridge_reaches_the_server -- --ignored`
    #[tokio::test]
    #[ignore]
    async fn the_bridge_reaches_the_server() {
        use std::io::{BufRead, BufReader, Write};
        use std::process::{Command, Stdio};

        use crate::services::activity::Actor;
        use crate::services::{mcp, ServiceManager};

        let me = std::env::current_exe().unwrap();
        // target/debug/deps/<test>.exe → target/debug/rezure-mcp.exe
        let bridge = me
            .parent()
            .and_then(|deps| deps.parent())
            .unwrap()
            .join("rezure-mcp.exe");
        assert!(
            bridge.is_file(),
            "build it first: cargo build -p rezure-mcp"
        );

        let user = format!("rezure-test-{}", uuid::Uuid::new_v4().simple());
        let (ctx, _) = Ctx::for_test(ServiceManager::new(Vec::new()));
        mcp::set_access(&ctx, Level::ReadOnly, Actor::Ui).unwrap();
        let runtime = tokio::spawn(run_on(ctx.clone(), pipe_name_for(&user)));
        assert!(reachable(&pipe_name_for(&user)).await);

        let answer = tokio::task::spawn_blocking(move || {
            let mut child = Command::new(&bridge)
                .env("USERNAME", &user)
                .env("REZURE_MCP_APP_EXE", &me)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let mut stdin = child.stdin.take().unwrap();
            writeln!(
                stdin,
                r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2025-06-18","capabilities":{{}},"clientInfo":{{"name":"bridge-test","version":"1"}}}}}}"#
            )
            .unwrap();
            let mut line = String::new();
            BufReader::new(child.stdout.take().unwrap())
                .read_line(&mut line)
                .unwrap();
            drop(stdin);
            let _ = child.wait();
            line
        })
        .await
        .unwrap();

        let answer: serde_json::Value = serde_json::from_str(&answer).unwrap();
        assert_eq!(answer["result"]["serverInfo"]["name"], "rezure");
        // Rezure's own instructions, not the bridge's "can't reach it".
        let instructions = answer["result"]["instructions"].as_str().unwrap();
        assert!(instructions.contains("not Laragon"), "{instructions}");
        runtime.abort();
    }

    /// End to end: an MCP client over the real pipe gets Rezure's tools.
    #[tokio::test]
    async fn an_mcp_client_over_the_pipe_lists_the_tools() {
        use rmcp::model::ClientConfig;
        use rmcp::{ClientHandler, ServiceExt};

        use crate::services::activity::Actor;
        use crate::services::{mcp, ServiceManager};

        #[derive(Clone)]
        struct Probe;
        impl ClientHandler for Probe {
            fn get_info(&self) -> ClientConfig {
                ClientConfig::default()
            }
        }

        let (ctx, _) = Ctx::for_test(ServiceManager::new(Vec::new()));
        mcp::set_access(&ctx, Level::ReadOnly, Actor::Ui).unwrap();
        let name = unique_name("e2e");
        let runtime = tokio::spawn(run_on(ctx.clone(), name.clone()));

        let mut pipe = None;
        for _ in 0..50 {
            if let Ok(opened) = ClientOptions::new().open(&name) {
                pipe = Some(opened);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let client = Probe.serve(pipe.expect("the pipe opens")).await.unwrap();
        let tools = client.list_tools(None).await.unwrap().tools;

        assert!(tools.iter().any(|tool| tool.name == "storage_paths"));
        client.cancel().await.unwrap();
        runtime.abort();
    }
}
