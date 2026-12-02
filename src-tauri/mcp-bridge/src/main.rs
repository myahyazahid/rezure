//! `rezure-mcp.exe`: what an AI app (Claude Desktop, Claude Code, Cursor,
//! VS Code) starts to talk to Rezure over MCP (TahapMCP-05 in
//! `docs/v3/rezure-app-v3.9-phases-tasks.md`).
//!
//! It speaks no MCP itself: it opens Rezure's named pipe
//! (`\\.\pipe\rezure-mcp-<user>`), checks that the process serving it is the
//! Rezure installed beside it, and then only passes bytes — stdin to the
//! pipe, the pipe to stdout — so it never needs an update when Rezure's
//! tools change. The MCP server itself runs inside Rezure.
//!
//! When the pipe isn't there it still answers, through [`fallback`], with
//! why: Rezure isn't running, or its MCP is turned off. In those two cases
//! [`launch`] opens Rezure (or connects, once its MCP is on) as soon as the
//! AI app asks for something only Rezure can answer, and hands the session
//! over to it.

mod fallback;
mod launch;
mod pipe;

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use fallback::Unavailable;
use pipe::{OpenError, Pipe};
use windows_sys::Win32::System::Console::{FreeConsole, GetConsoleProcessList};

/// Rezure's own executable, in the folder this bridge is installed in (the
/// installer puts both there, and a dev build puts both in
/// `target/<profile>/`). Follows `productName` in `tauri.conf.json`: keep
/// the two in step.
const APP_EXE: &str = "rezureapp.exe";

fn main() {
    detach_from_a_console_of_our_own();
    let app = expected_app();
    let name = pipe::pipe_name();
    match connect(&name, &app) {
        Ok(pipe) => run_bridge(pipe, io::stdin().lock()),
        Err(why @ (Unavailable::NotRunning | Unavailable::TurnedOff)) => {
            let mut input = io::stdin().lock();
            let handed = {
                let mut output = io::stdout().lock();
                launch::serve(&mut input, &mut output, &why, &mut |tick| {
                    launch::open(&app, &name, tick)
                })
            };
            // What the AI app sent past the request that reached Rezure is
            // still in `input`'s buffer, and reaches the pipe first.
            if let Ok(Some(pipe)) = handed {
                run_bridge(pipe, input);
            }
        }
        Err(why) => {
            let _ = fallback::serve(io::stdin().lock(), io::stdout().lock(), &why);
        }
    }
}

/// Where Rezure's executable should be. A debug build of the bridge may be
/// pointed elsewhere with `REZURE_MCP_APP_EXE`, for running it from a
/// terminal against a dev build; a release build never reads it, so nothing
/// in the environment can make it trust another program.
fn expected_app() -> PathBuf {
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("REZURE_MCP_APP_EXE") {
        return PathBuf::from(path);
    }
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(APP_EXE)))
        .unwrap_or_else(|| PathBuf::from(APP_EXE))
}

/// Opens the pipe `name` and checks that the process serving it is `app`.
fn connect(name: &str, app: &Path) -> Result<Pipe, Unavailable> {
    match Pipe::open(name) {
        Ok(pipe) => match pipe.server_exe() {
            Ok(server) if pipe::same_file(&server, app) => Ok(pipe),
            Ok(server) => Err(Unavailable::NotRezure {
                holder: server.display().to_string(),
            }),
            // A server that can't even be identified (another user's
            // process) is refused like any other that isn't Rezure.
            Err(err) => Err(Unavailable::NotRezure {
                holder: format!("a process that couldn't be identified: {err}"),
            }),
        },
        Err(OpenError::Missing) => Err(if pipe::running(app) {
            Unavailable::TurnedOff
        } else {
            Unavailable::NotRunning
        }),
        Err(OpenError::Other(err)) => Err(Unavailable::Failed(err.to_string())),
    }
}

/// Passes bytes both ways until either side closes, then exits: the AI app
/// closing `input` (its stdin) ends the session, and so does Rezure closing
/// the pipe (MCP turned off, Rezure quitting).
fn run_bridge(pipe: Pipe, input: impl Read) -> ! {
    let pipe = Arc::new(pipe);
    let from_rezure = Arc::clone(&pipe);
    std::thread::spawn(move || {
        let _ = pump_out(&from_rezure, io::stdout());
        std::process::exit(0);
    });
    let _ = pump_in(input, &pipe);
    std::process::exit(0);
}

/// Copies `input` into the pipe until `input` ends.
fn pump_in(mut input: impl Read, pipe: &Pipe) -> io::Result<()> {
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let read = match input.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(read) => read,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        };
        pipe.write_all(&buf[..read])?;
    }
}

/// Copies the pipe into `output` until the pipe closes, flushing as it goes
/// so a message reaches the AI app as soon as it's whole.
fn pump_out(pipe: &Pipe, mut output: impl Write) -> io::Result<()> {
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let read = pipe.read(&mut buf)?;
        if read == 0 {
            return output.flush();
        }
        output.write_all(&buf[..read])?;
        output.flush()?;
    }
}

/// Lets go of a console window opened just for this process.
///
/// An AI app that starts the bridge without `CREATE_NO_WINDOW` would
/// otherwise leave a console window on screen for as long as the session
/// lasts. Only a console nobody else is attached to is let go, so running
/// the bridge by hand from a terminal keeps that terminal. Stdin and stdout
/// are the AI app's pipes either way, and stay as they are.
fn detach_from_a_console_of_our_own() {
    let mut attached = [0u32; 2];
    // SAFETY: the buffer holds two entries, as the count says.
    let count = unsafe { GetConsoleProcessList(attached.as_mut_ptr(), attached.len() as u32) };
    if count == 1 {
        // SAFETY: only detaches this process from its console.
        unsafe { FreeConsole() };
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX};
    use windows_sys::Win32::System::Pipes::{
        CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
    };

    use super::*;

    pub(crate) fn unique_name(tag: &str) -> String {
        format!(
            r"\\.\pipe\rezure-mcp-bridge-test-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        )
    }

    /// A pipe server in this test process — a stand-in for Rezure's.
    pub(crate) fn fake_server(name: &str) -> Pipe {
        let wide: Vec<u16> = OsStr::new(name).encode_wide().chain(Some(0)).collect();
        // SAFETY: `wide` outlives the call; the handle goes to the `Pipe`.
        let handle = unsafe {
            CreateNamedPipeW(
                wide.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                PIPE_UNLIMITED_INSTANCES,
                64 * 1024,
                64 * 1024,
                0,
                std::ptr::null(),
            )
        };
        assert_ne!(
            handle,
            windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE,
            "{}",
            io::Error::last_os_error()
        );
        Pipe::from_handle(handle)
    }

    #[test]
    fn bytes_go_both_ways_through_the_pipe() {
        let name = unique_name("pump");
        let server = fake_server(&name);
        let client = Arc::new(Pipe::open(&name).unwrap());
        assert!(!server.handle().is_null());

        let sender = Arc::clone(&client);
        let sending =
            std::thread::spawn(move || pump_in(&b"{\"jsonrpc\":\"2.0\",\"id\":1}\n"[..], &sender));
        let mut received = vec![0u8; 64];
        let read = server.read(&mut received).unwrap();
        assert_eq!(&received[..read], b"{\"jsonrpc\":\"2.0\",\"id\":1}\n");
        sending.join().unwrap().unwrap();

        server.write_all(b"{\"result\":{}}\n").unwrap();
        drop(server);
        let mut output = Vec::new();
        pump_out(&client, &mut output).unwrap();
        assert_eq!(output, b"{\"result\":{}}\n");
    }

    #[test]
    fn a_pipe_served_by_another_program_is_refused() {
        let name = unique_name("owner");
        let _server = fake_server(&name);

        // This test process serves the pipe, so it's "Rezure" only when it's
        // the program the bridge expects.
        let refused = connect(&name, Path::new(r"C:\Program Files\Rezure\rezureapp.exe"));
        match refused {
            Err(Unavailable::NotRezure { holder }) => {
                let me = std::env::current_exe().unwrap();
                assert!(pipe::same_file(Path::new(&holder), &me), "{holder}");
            }
            other => panic!("expected a refusal, got {:?}", other.err()),
        }

        let _second = fake_server(&name);
        assert!(connect(&name, &std::env::current_exe().unwrap()).is_ok());
    }

    #[test]
    fn no_pipe_means_not_running_or_turned_off() {
        let name = unique_name("missing");
        let me = std::env::current_exe().unwrap();

        // The expected program isn't running: Rezure is closed.
        assert_eq!(
            connect(&name, Path::new(r"C:\no\such\rezureapp.exe")).err(),
            Some(Unavailable::NotRunning)
        );
        // It is (this test process stands in for it): MCP is off.
        assert_eq!(connect(&name, &me).err(), Some(Unavailable::TurnedOff));
    }
}
