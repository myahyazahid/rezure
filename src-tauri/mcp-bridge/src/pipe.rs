//! Rezure's named pipe, from the client side: finding it, checking it's
//! really Rezure's, and reading and writing it from two threads at once.

use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_BROKEN_PIPE, ERROR_FILE_NOT_FOUND, ERROR_IO_PENDING,
    ERROR_PIPE_BUSY, ERROR_PIPE_NOT_CONNECTED, GENERIC_READ, GENERIC_WRITE, HANDLE,
    INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_FLAG_OVERLAPPED, OPEN_EXISTING, SECURITY_IDENTIFICATION,
    SECURITY_SQOS_PRESENT,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Pipes::{GetNamedPipeServerProcessId, WaitNamedPipeW};
use windows_sys::Win32::System::Threading::{
    CreateEventW, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::System::IO::{GetOverlappedResult, OVERLAPPED};

/// The pipe's name for the user `username`: `\\.\pipe\rezure-mcp-<user>`,
/// with anything but letters, digits, `.`, `_` and `-` turned into `-`.
///
/// **The same rule as `services::mcp::pipe::pipe_name_for` in the app**,
/// written twice because this crate doesn't depend on the app's. The tests
/// on both sides check the same examples.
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

/// The pipe's name for the user this runs as.
pub fn pipe_name() -> String {
    pipe_name_for(&std::env::var("USERNAME").unwrap_or_default())
}

fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain(Some(0)).collect()
}

/// An owned handle, closed on drop.
struct Owned(HANDLE);

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: the handle is this value's alone.
        unsafe { CloseHandle(self.0) };
    }
}

/// Why the pipe couldn't be opened.
#[derive(Debug)]
pub enum OpenError {
    /// No pipe by that name: Rezure isn't running, or its MCP is off.
    Missing,
    Other(io::Error),
}

/// One end of a pipe, opened for overlapped I/O so one thread can wait on a
/// read while another writes. (On a handle opened for synchronous I/O,
/// Windows runs the two one after the other: a pending read would hold up
/// every write.)
pub struct Pipe(Owned);

// SAFETY: a pipe handle may be used from any thread; each read and write
// carries its own OVERLAPPED and event.
unsafe impl Send for Pipe {}
unsafe impl Sync for Pipe {}

impl Pipe {
    /// Opens the pipe `name`, waiting a few seconds if every instance is
    /// busy. Identification-level only: the server can learn who connected,
    /// never act as them.
    pub fn open(name: &str) -> Result<Self, OpenError> {
        let wide_name = wide(OsStr::new(name));
        for _ in 0..5 {
            // SAFETY: `wide_name` is NUL-terminated and outlives the call;
            // a returned handle is owned by the `Pipe`.
            let handle = unsafe {
                CreateFileW(
                    wide_name.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                    std::ptr::null_mut(),
                )
            };
            if handle != INVALID_HANDLE_VALUE {
                return Ok(Self(Owned(handle)));
            }
            // SAFETY: reads this thread's last error, nothing else.
            match unsafe { GetLastError() } {
                ERROR_FILE_NOT_FOUND => return Err(OpenError::Missing),
                ERROR_PIPE_BUSY => {
                    // SAFETY: as above.
                    unsafe { WaitNamedPipeW(wide_name.as_ptr(), 2000) };
                }
                code => return Err(OpenError::Other(io::Error::from_raw_os_error(code as i32))),
            }
        }
        Err(OpenError::Other(io::Error::new(
            io::ErrorKind::TimedOut,
            "every instance of Rezure's MCP pipe stayed busy",
        )))
    }

    /// Wraps a handle opened elsewhere with `FILE_FLAG_OVERLAPPED` — a test's
    /// server end.
    #[cfg(test)]
    pub(crate) fn from_handle(handle: HANDLE) -> Self {
        Self(Owned(handle))
    }

    #[cfg(test)]
    pub(crate) fn handle(&self) -> HANDLE {
        self.0 .0
    }

    /// The full path of the process serving this pipe.
    pub fn server_exe(&self) -> io::Result<PathBuf> {
        let mut pid = 0u32;
        // SAFETY: the handle is open; `pid` is written by the call.
        if unsafe { GetNamedPipeServerProcessId(self.0 .0, &mut pid) } == 0 {
            return Err(io::Error::last_os_error());
        }
        process_path(pid)
    }

    /// Reads what's there, up to `buf`'s length. `Ok(0)` once the other end
    /// has closed.
    pub fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        let len = buf.len().min(u32::MAX as usize) as u32;
        // SAFETY: `buf` outlives the operation, which `finish` waits out.
        self.finish(|overlapped| unsafe {
            ReadFile(
                self.0 .0,
                buf.as_mut_ptr(),
                len,
                std::ptr::null_mut(),
                overlapped,
            )
        })
    }

    /// Writes all of `buf`.
    pub fn write_all(&self, mut buf: &[u8]) -> io::Result<()> {
        while !buf.is_empty() {
            let len = buf.len().min(u32::MAX as usize) as u32;
            // SAFETY: as in `read`.
            let written = self.finish(|overlapped| unsafe {
                WriteFile(
                    self.0 .0,
                    buf.as_ptr(),
                    len,
                    std::ptr::null_mut(),
                    overlapped,
                )
            })?;
            if written == 0 {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            buf = &buf[written..];
        }
        Ok(())
    }

    /// Starts an overlapped operation with `start` and waits for it,
    /// returning the bytes moved. A closed other end reads as `Ok(0)`.
    fn finish(&self, start: impl FnOnce(*mut OVERLAPPED) -> i32) -> io::Result<usize> {
        // SAFETY: a manual-reset event, unnamed, owned below.
        let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if event.is_null() {
            return Err(io::Error::last_os_error());
        }
        let event = Owned(event);
        // SAFETY: an all-zero OVERLAPPED is the documented starting state.
        let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
        overlapped.hEvent = event.0;

        if start(&mut overlapped) == 0 {
            // SAFETY: reads this thread's last error.
            let code = unsafe { GetLastError() };
            if code != ERROR_IO_PENDING {
                return closed_or(code);
            }
        }
        let mut moved = 0u32;
        // SAFETY: `overlapped` belongs to the operation just started and
        // lives until it's complete, which this call waits for.
        if unsafe { GetOverlappedResult(self.0 .0, &overlapped, &mut moved, 1) } == 0 {
            // SAFETY: as above.
            return closed_or(unsafe { GetLastError() });
        }
        Ok(moved as usize)
    }
}

/// `Ok(0)` for the errors that mean the other end went away, the error
/// itself otherwise.
fn closed_or(code: u32) -> io::Result<usize> {
    match code {
        ERROR_BROKEN_PIPE | ERROR_PIPE_NOT_CONNECTED => Ok(0),
        code => Err(io::Error::from_raw_os_error(code as i32)),
    }
}

/// The full path of process `pid`'s executable. Fails for a process of
/// another user (or a protected one), which can't be opened.
fn process_path(pid: u32) -> io::Result<PathBuf> {
    // SAFETY: a query-only handle, owned below.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return Err(io::Error::last_os_error());
    }
    let process = Owned(process);
    let mut buffer = vec![0u16; 32 * 1024];
    let mut len = buffer.len() as u32;
    // SAFETY: `buffer` holds `len` units; `len` is set to what was written.
    if unsafe {
        QueryFullProcessImageNameW(process.0, PROCESS_NAME_WIN32, buffer.as_mut_ptr(), &mut len)
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(PathBuf::from(String::from_utf16_lossy(
        &buffer[..len as usize],
    )))
}

/// Whether `a` and `b` name the same file: compared after resolving both,
/// ignoring case as Windows does. A path that doesn't exist matches nothing.
pub fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a.as_os_str().eq_ignore_ascii_case(b.as_os_str()),
        _ => false,
    }
}

/// Whether a process running `exe` is up, among the ones this user can see.
pub fn running(exe: &Path) -> bool {
    // SAFETY: a snapshot handle, owned below.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return false;
    }
    let snapshot = Owned(snapshot);
    // SAFETY: zeroed with the size set, as the API asks.
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    // SAFETY: `entry` is valid for writing on every call.
    let mut more = unsafe { Process32FirstW(snapshot.0, &mut entry) } != 0;
    while more {
        if let Ok(path) = process_path(entry.th32ProcessID) {
            if same_file(&path, exe) {
                return true;
            }
        }
        // SAFETY: as above.
        more = unsafe { Process32NextW(snapshot.0, &mut entry) } != 0;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The same examples as the app's `pipe::tests::the_name_is_per_user_and_safe`:
    /// the two must build the same name.
    #[test]
    fn the_name_matches_the_apps_rule() {
        assert_eq!(pipe_name_for("yahya"), r"\\.\pipe\rezure-mcp-yahya");
        assert_eq!(
            pipe_name_for("- LENOVO -"),
            r"\\.\pipe\rezure-mcp---LENOVO--"
        );
        assert_eq!(pipe_name_for(r"a\b"), r"\\.\pipe\rezure-mcp-a-b");
        assert_eq!(pipe_name_for(""), r"\\.\pipe\rezure-mcp-user");
    }

    #[test]
    fn a_missing_pipe_is_reported_as_missing() {
        assert!(matches!(
            Pipe::open(r"\\.\pipe\rezure-mcp-test-nobody-here"),
            Err(OpenError::Missing)
        ));
    }

    #[test]
    fn this_test_process_is_found_running_and_matched_by_path() {
        let me = std::env::current_exe().unwrap();
        assert!(running(&me));
        assert!(same_file(&me, &me));
        assert!(!same_file(&me, Path::new(r"C:\no\such\rezureapp.exe")));
        assert!(!running(Path::new(r"C:\no\such\rezureapp.exe")));
    }
}
