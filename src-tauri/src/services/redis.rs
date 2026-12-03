//! Redis: the in-memory store Laravel's queues, cache, sessions and Horizon
//! talk to. The service itself is `process::Launch::Redis`; this module
//! holds what is particular to Redis: its id, its port, and the two
//! questions only Redis can answer about itself.
//!
//! # The build
//!
//! Redis has no official Windows build. The pinned one
//! (`binaries::MANIFEST`, id `redis`) is redis-windows/redis-windows: the
//! upstream source compiled with MSYS2, with its `msys-*.dll` runtime beside
//! `redis-server.exe`. Lua scripting (`EVAL`) works in it, which is what
//! Horizon needs and the long-abandoned 3.x Microsoft port lacked.
//!
//! # Running it
//!
//! `127.0.0.1:6379`, `protected-mode yes`, no password: the same stance as
//! Rezure's MariaDB and its passwordless `root`, safe only because nothing
//! off this machine can connect. Laravel's defaults (`REDIS_HOST=127.0.0.1`,
//! `REDIS_PASSWORD=null`, `REDIS_PORT=6379`) connect without editing `.env`.
//!
//! Data is kept in `data\redis\dump.rdb` (an RDB snapshot on Redis's own
//! default schedule), so queued jobs and cached values survive a restart.
//! Stopping the service sends `SHUTDOWN SAVE`, which writes that snapshot
//! before the server exits: a kill would lose whatever changed since the
//! last one.
//!
//! # Talking to it
//!
//! Both questions are asked over Redis's own wire protocol (RESP) on a plain
//! TCP connection rather than by running `redis-cli.exe`: one short request
//! and one line back, with no process to spawn and no console to hide.

use std::io::{self, BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

/// The service's id, and its id in `binaries::MANIFEST`.
pub const SERVICE_ID: &str = "redis";

/// What the Services page calls it.
pub const SERVICE_NAME: &str = "Redis";

/// Redis's own default port, and the one Laravel's `config/database.php`
/// falls back to.
pub const PORT: u16 = 6379;

/// How long one request may take to connect, or to be answered. A local
/// server either answers at once or isn't up yet.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(2);

/// How long `SHUTDOWN SAVE` is given to answer before it is taken as
/// accepted. A server that is saving a large dataset says nothing until it
/// has finished and closed the connection; that wait belongs to
/// `process::wait_for_exit`, not to this request.
const SHUTDOWN_REPLY_TIMEOUT: Duration = Duration::from_secs(5);

/// `args` as a RESP array of bulk strings: how every client sends a command.
fn encode(args: &[&str]) -> Vec<u8> {
    let mut out = format!("*{}\r\n", args.len()).into_bytes();
    for arg in args {
        out.extend_from_slice(format!("${}\r\n", arg.len()).as_bytes());
        out.extend_from_slice(arg.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    out
}

/// A connection to the server on `port`.
///
/// Kept apart from [`exchange`] because their errors mean different things:
/// Windows retries a refused connection until the timeout, so nothing
/// listening reads as `TimedOut` here, while `TimedOut` on a reply means a
/// server that is busy saving.
fn connect(port: u16) -> io::Result<TcpStream> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    TcpStream::connect_timeout(&addr, REQUEST_TIMEOUT)
}

/// Sends `args` to the server on `port` and reads the first line of its
/// reply, without its line ending.
fn request(port: u16, args: &[&str], reply_timeout: Duration) -> io::Result<String> {
    exchange(connect(port)?, args, reply_timeout)
}

/// Sends `args` on `stream` and reads the first line of the reply, without
/// its line ending. `Ok("")` when the server closed the connection without
/// answering, which is what a successful `SHUTDOWN` does.
fn exchange(mut stream: TcpStream, args: &[&str], reply_timeout: Duration) -> io::Result<String> {
    stream.set_write_timeout(Some(REQUEST_TIMEOUT))?;
    stream.set_read_timeout(Some(reply_timeout))?;
    stream.write_all(&encode(args))?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line)?;
    Ok(line.trim_end().to_string())
}

/// Whether a reply line says the server is ready for commands. `-LOADING`
/// (still reading `dump.rdb` back in) is not: Laravel's first command would
/// fail with it.
fn is_pong(reply: &str) -> bool {
    reply == "+PONG"
}

/// Whether the Redis server on `port` answers `PING` with `PONG`: listening,
/// and done loading its data.
pub fn is_ready(port: u16) -> bool {
    request(port, &["PING"], REQUEST_TIMEOUT).is_ok_and(|reply| is_pong(&reply))
}

/// Whether a reply to `SHUTDOWN SAVE` means the server is on its way out.
///
/// A server that shuts down answers nothing: it closes the connection, which
/// reads as an empty line or as a reset. Only an error reply (`-ERR Errors
/// trying to SHUTDOWN`, when the snapshot couldn't be written) means it is
/// still running.
fn shutdown_accepted(reply: &io::Result<String>) -> bool {
    match reply {
        Ok(line) => !line.starts_with('-'),
        Err(err) => matches!(
            err.kind(),
            io::ErrorKind::ConnectionReset
                | io::ErrorKind::ConnectionAborted
                | io::ErrorKind::UnexpectedEof
                | io::ErrorKind::TimedOut
                | io::ErrorKind::WouldBlock
        ),
    }
}

/// Asks the Redis server on `port` to write its snapshot and exit; whether
/// it accepted. When it refuses, its reason is logged, and the caller kills
/// it instead.
pub fn request_shutdown(port: u16) -> bool {
    let stream = match connect(port) {
        Ok(stream) => stream,
        Err(err) => {
            log::warn!("could not reach redis to shut it down: {err}");
            return false;
        }
    };
    let reply = exchange(stream, &["SHUTDOWN", "SAVE"], SHUTDOWN_REPLY_TIMEOUT);
    let accepted = shutdown_accepted(&reply);
    if !accepted {
        match &reply {
            Ok(line) => log::warn!("redis refused SHUTDOWN SAVE: {line}"),
            Err(err) => log::warn!("could not ask redis to shut down: {err}"),
        }
    }
    accepted
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn commands_are_sent_as_resp_arrays_of_bulk_strings() {
        assert_eq!(encode(&["PING"]), b"*1\r\n$4\r\nPING\r\n");
        assert_eq!(
            encode(&["SHUTDOWN", "SAVE"]),
            b"*2\r\n$8\r\nSHUTDOWN\r\n$4\r\nSAVE\r\n"
        );
    }

    #[test]
    fn only_pong_means_ready() {
        assert!(is_pong("+PONG"));
        assert!(!is_pong("-LOADING Redis is loading the dataset in memory"));
        assert!(!is_pong(""));
    }

    #[test]
    fn a_closed_connection_is_an_accepted_shutdown_and_an_error_is_not() {
        assert!(shutdown_accepted(&Ok(String::new())));
        assert!(shutdown_accepted(&Err(io::Error::from(
            io::ErrorKind::ConnectionReset
        ))));
        assert!(!shutdown_accepted(&Ok(
            "-ERR Errors trying to SHUTDOWN. Check logs.".to_string()
        )));
        assert!(!shutdown_accepted(&Err(io::Error::from(
            io::ErrorKind::ConnectionRefused
        ))));
    }

    /// A stand-in server that answers one request with `reply`.
    fn answer_once(reply: &'static [u8]) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 64];
                let _ = io::Read::read(&mut stream, &mut buf);
                let _ = stream.write_all(reply);
            }
        });
        port
    }

    #[test]
    fn ready_once_the_server_answers_pong() {
        assert!(is_ready(answer_once(b"+PONG\r\n")));
        assert!(!is_ready(answer_once(b"-LOADING Redis is loading\r\n")));
    }

    #[test]
    fn nothing_listening_is_not_ready() {
        // Bound and dropped: nothing listens there now.
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        assert!(!is_ready(port));
        assert!(!request_shutdown(port));
    }
}
