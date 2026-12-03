//! Service output, kept in Rust: one rolling buffer per source.
//!
//! Every line a service writes to stdout/stderr lands here first (see
//! `ProcessService::spawn_log_readers`), with its level already worked out
//! by [`classify`], and only then goes to the frontend as [`LOG_EVENT`]. So
//! what a service said before the Logs page was open (or before the window
//! had loaded at all) is still there to show: the page asks for the
//! [`backlog`] when it loads and carries on from the events.
//!
//! A source is a service's id (`nginx`, `php-8.3.0`, `dev-<project>`), each
//! with its own buffer of the last [`CAPACITY`] lines, so a chatty dev server
//! can't push the database's startup out. Some services write their story to
//! a file instead of their output (nginx's `error.log`, SQL Server
//! LocalDB's); those are listed as sources too, read from disk on demand —
//! see [`sources`]. One list of sources is what `read_log` over MCP (v3.9)
//! offers.
//!
//! Like the activity stream, this lives in memory only and is never sent
//! anywhere but Rezure's own window.

use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

use crate::services::ctx::Ctx;
use crate::services::resolve::{self, Choice};
use crate::utils::error::AppError;
use crate::utils::sync::lock;

/// Emitted with each new [`LogLine`] as its payload, as it's written.
pub const LOG_EVENT: &str = "service://log";

/// How many lines each source keeps. The oldest is dropped past that. The
/// same as the frontend's own cap, which spans every source.
pub const CAPACITY: usize = 1000;

/// How much of the end of a log file is read for its last lines. nginx's
/// `error.log` is never rotated, so reading it whole could mean megabytes.
const FILE_TAIL_BYTES: u64 = 512 * 1024;

/// Where a line came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LogStream {
    Stdout,
    Stderr,
    /// Read from a log file — see [`SourceKind::File`].
    File,
}

/// How serious a line says it is — see [`classify`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Info,
    Warn,
    Error,
}

/// One line of a source's log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogLine {
    /// Counts up across every source, so lines from several sources can be
    /// put back in the order they were written, and a listener can tell
    /// which lines it already has. For a line read from a file: its place
    /// among the lines returned, from 1.
    pub seq: u64,
    /// When it was written, in milliseconds since the Unix epoch; never
    /// earlier than the line before it. For a line read from a file: when
    /// the file was last written.
    pub at: u64,
    /// The source's id — see [`Source::id`].
    pub source: String,
    pub stream: LogStream,
    pub level: Level,
    pub text: String,
}

/// Told about each line once it's in the buffer — in the app, to send it to
/// the frontend. A plain callback (rather than an `AppHandle`) so
/// `ProcessService` stays testable without a running Tauri app.
pub type LogSink = Arc<dyn Fn(&LogLine) + Send + Sync>;

/// The buffers: a handle that clones cheaply, shared by every service, the
/// `Ctx` and the app's managed state.
#[derive(Clone)]
pub struct Logs {
    inner: Arc<Mutex<Buffers>>,
}

struct Buffers {
    sources: HashMap<String, VecDeque<LogLine>>,
    capacity: usize,
    last_seq: u64,
    last_at: u64,
}

impl Default for Logs {
    fn default() -> Self {
        Self::new()
    }
}

impl Logs {
    /// Empty buffers keeping the last [`CAPACITY`] lines per source.
    pub fn new() -> Self {
        Self::with_capacity(CAPACITY)
    }

    fn with_capacity(capacity: usize) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Buffers {
                sources: HashMap::new(),
                capacity,
                last_seq: 0,
                last_at: 0,
            })),
        }
    }

    /// Keeps `text`, written by `source` on `stream` just now, and returns
    /// the line it became.
    pub fn push(&self, source: &str, stream: LogStream, text: &str) -> LogLine {
        self.push_at(source, stream, text, now_ms())
    }

    /// [`Logs::push`] as of `at`, or as of the previous line if that's
    /// later (the clock can be set back).
    fn push_at(&self, source: &str, stream: LogStream, text: &str, at: u64) -> LogLine {
        let level = classify(text);
        let mut buffers = lock(&self.inner);
        buffers.last_seq += 1;
        buffers.last_at = buffers.last_at.max(at);
        let line = LogLine {
            seq: buffers.last_seq,
            at: buffers.last_at,
            source: source.to_string(),
            stream,
            level,
            text: text.to_string(),
        };
        let capacity = buffers.capacity;
        let kept = buffers.sources.entry(source.to_string()).or_default();
        if kept.len() == capacity {
            kept.pop_front();
        }
        kept.push_back(line.clone());
        line
    }

    /// The last `lines` lines of `source`, or of every source together when
    /// `None`, oldest first.
    pub fn backlog(&self, source: Option<&str>, lines: usize) -> Vec<LogLine> {
        let mut found = self.matching(source, |_| true);
        let skip = found.len().saturating_sub(lines);
        found.drain(..skip);
        found
    }

    /// Every line still kept that came after line `seq`, of `source` or of
    /// every source when `None`, oldest first. `0` gives them all.
    pub fn after(&self, source: Option<&str>, seq: u64) -> Vec<LogLine> {
        self.matching(source, |line| line.seq > seq)
    }

    /// The `seq` of the newest line of any source, `0` before the first.
    pub fn last_seq(&self) -> u64 {
        lock(&self.inner).last_seq
    }

    /// Every source that has written at least one line still kept.
    pub fn sources(&self) -> Vec<String> {
        let buffers = lock(&self.inner);
        let mut ids: Vec<String> = buffers
            .sources
            .iter()
            .filter(|(_, lines)| !lines.is_empty())
            .map(|(id, _)| id.clone())
            .collect();
        ids.sort();
        ids
    }

    fn matching(&self, source: Option<&str>, keep: impl Fn(&LogLine) -> bool) -> Vec<LogLine> {
        let buffers = lock(&self.inner);
        match source {
            Some(id) => buffers
                .sources
                .get(id)
                .map(|lines| lines.iter().filter(|line| keep(line)).cloned().collect())
                .unwrap_or_default(),
            None => {
                let mut all: Vec<LogLine> = buffers
                    .sources
                    .values()
                    .flatten()
                    .filter(|line| keep(line))
                    .cloned()
                    .collect();
                all.sort_by_key(|line| line.seq);
                all
            }
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

// ---- Level ----

/// The level a word a service writes stands for.
fn level_of(word: &str) -> Option<Level> {
    Some(match word {
        "emerg" | "alert" | "crit" | "critical" | "error" | "err" | "fatal" | "panic"
        | "fatal error" | "parse error" => Level::Error,
        "warning" | "warn" | "deprecated" => Level::Warn,
        "note" | "notice" | "info" | "debug" | "system" | "log" => Level::Info,
        _ => return None,
    })
}

/// How serious `text` says it is.
///
/// nginx, PHP, the databases, Mailpit and Redis all write plain text, so this
/// goes by content. The level a line declares about itself wins, first match
/// in this order: Redis's `#`/`*` mark after its timestamp (see
/// [`redis_declared`]); `[Warning]`/`[ERROR]` (MariaDB, MySQL) and `[warn]`/
/// `[error]` (nginx); `PHP Warning:`/`PHP Fatal error:` (PHP);
/// `WARNING:`/`ERROR:` (PostgreSQL); `level=warn` (Mailpit). MariaDB writes
/// "[Warning] Aborted connection … (Got an error reading communication
/// packets)": a warning, which a plain search for "error" would count as an
/// error. A line that declares nothing falls back to that search.
///
/// Moved from the frontend's `logs` store in TahapFND-12, rule for rule, so
/// the Logs page colours lines exactly as it did.
pub fn classify(text: &str) -> Level {
    let declared = redis_declared(text)
        .or_else(|| bracketed(text))
        .or_else(|| php_declared(text))
        .or_else(|| postgres_declared(text))
        .or_else(|| level_field(text));
    if let Some(level) = declared.as_deref().and_then(level_of) {
        return level;
    }
    let lower = text.to_lowercase();
    if lower.contains("error") || lower.contains("fatal") {
        Level::Error
    } else if lower.contains("warn") {
        Level::Warn
    } else {
        Level::Info
    }
}

/// A character a regex `\w` matches.
fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// Whether a word starting at `at` starts at a word boundary.
fn starts_word(bytes: &[u8], at: usize) -> bool {
    at == 0 || !is_word(bytes[at - 1])
}

/// Whether `rest` starts with `word`, ignoring ASCII case.
fn starts_with_ignore_case(rest: &[u8], word: &str) -> bool {
    rest.len() >= word.len() && rest[..word.len()].eq_ignore_ascii_case(word.as_bytes())
}

/// The first `[word]` naming a level, any case, lowercased.
fn bracketed(text: &str) -> Option<String> {
    const WORDS: [&str; 14] = [
        "emerg", "alert", "crit", "critical", "error", "err", "fatal", "warning", "warn", "note",
        "notice", "info", "debug", "system",
    ];
    let bytes = text.as_bytes();
    for (open, _) in bytes.iter().enumerate().filter(|(_, b)| **b == b'[') {
        let Some(len) = bytes[open + 1..].iter().position(|b| *b == b']') else {
            break;
        };
        let word = text[open + 1..open + 1 + len].to_ascii_lowercase();
        if WORDS.contains(&word.as_str()) {
            return Some(word);
        }
    }
    None
}

/// The level in the first `PHP Warning`/`PHP Fatal error`/…, any case,
/// lowercased.
fn php_declared(text: &str) -> Option<String> {
    const PHRASES: [&str; 5] = [
        "fatal error",
        "parse error",
        "warning",
        "notice",
        "deprecated",
    ];
    let bytes = text.as_bytes();
    for at in 0..bytes.len() {
        if !starts_word(bytes, at) || !starts_with_ignore_case(&bytes[at..], "php ") {
            continue;
        }
        let rest = &bytes[at + 4..];
        for phrase in PHRASES {
            let ends_word = rest.get(phrase.len()).is_none_or(|b| !is_word(*b));
            if starts_with_ignore_case(rest, phrase) && ends_word {
                return Some(phrase.to_string());
            }
        }
    }
    None
}

/// The first PostgreSQL-style `WARNING:`/`ERROR:`/`DEBUG1:` followed by a
/// space, upper case only, lowercased.
fn postgres_declared(text: &str) -> Option<String> {
    const WORDS: [&str; 8] = [
        "PANIC", "FATAL", "ERROR", "WARNING", "NOTICE", "INFO", "LOG", "DEBUG",
    ];
    let bytes = text.as_bytes();
    for at in 0..bytes.len() {
        if !starts_word(bytes, at) {
            continue;
        }
        for word in WORDS {
            if !bytes[at..].starts_with(word.as_bytes()) {
                continue;
            }
            let mut end = at + word.len();
            if bytes.get(end).is_some_and(u8::is_ascii_digit) {
                end += 1;
            }
            let colon = bytes.get(end) == Some(&b':');
            if colon && text[end + 1..].chars().next().is_some_and(is_regex_space) {
                return Some(word.to_ascii_lowercase());
            }
        }
    }
    None
}

/// The level a Redis log line declares: `<pid>:<role> <dd Mon yyyy
/// hh:mm:ss.mmm> <mark> <message>`, where the mark is `.` (debug), `-`
/// (verbose), `*` (notice) or `#` (warning). Redis has no error level, so a
/// `#` line that says something failed counts as an error ("Failed opening
/// the temp RDB file … Permission denied"); any other `#` line is a warning.
fn redis_declared(text: &str) -> Option<String> {
    let (pid, rest) = text.split_once(':')?;
    if pid.is_empty() || !pid.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut role = rest.chars();
    if !matches!(role.next(), Some('M' | 'C' | 'S' | 'X')) || role.next() != Some(' ') {
        return None;
    }
    // Day, month, year, time, then the mark.
    let mut fields = role.as_str().splitn(6, ' ');
    let day = fields.next()?;
    let month = fields.next()?;
    let year = fields.next()?;
    let time = fields.next()?;
    let mark = fields.next()?;
    let message = fields.next().unwrap_or_default();
    let shaped = day.len() == 2
        && month.len() == 3
        && year.len() == 4
        && time.len() == 12
        && time.as_bytes()[2] == b':';
    if !shaped {
        return None;
    }
    // `#` lines every start and stop writes, about choices Rezure made on
    // purpose (no password, on loopback only) or about nothing at all:
    // counted as warnings, they would bury the ones that matter.
    const ROUTINE: [&str; 2] = ["does not require authentication", "is now ready to exit"];
    let level = match mark {
        "#" if ROUTINE.iter().any(|routine| message.contains(routine)) => "info",
        "#" => {
            let lower = message.to_lowercase();
            // "WARNING: … cannot be enforced" says its own level.
            let failed = !lower.starts_with("warning")
                && ["error", "fail", "can't", "cannot", "unable", "fatal"]
                    .iter()
                    .any(|word| lower.contains(word));
            if failed {
                "error"
            } else {
                "warning"
            }
        }
        "*" | "-" | "." => "info",
        _ => return None,
    };
    Some(level.to_string())
}

/// The value of the first `level=…` field naming a level, any case,
/// lowercased.
fn level_field(text: &str) -> Option<String> {
    const WORDS: [&str; 7] = [
        "error", "fatal", "panic", "warning", "warn", "info", "debug",
    ];
    let bytes = text.as_bytes();
    for at in 0..bytes.len() {
        if !starts_word(bytes, at) || !starts_with_ignore_case(&bytes[at..], "level=") {
            continue;
        }
        let value = &bytes[at + 6..];
        let len = value
            .iter()
            .position(|b| !is_word(*b))
            .unwrap_or(value.len());
        let word = String::from_utf8_lossy(&value[..len]).to_ascii_lowercase();
        if WORDS.contains(&word.as_str()) {
            return Some(word);
        }
    }
    None
}

/// What a JavaScript regex `\s` matches — the rule the frontend used.
fn is_regex_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

// ---- Sources ----

/// What a source's lines are read from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SourceKind {
    /// A service's own stdout/stderr, kept in [`Logs`].
    Output,
    /// A log file the service writes, read from disk when asked for.
    File,
}

/// One log there is to read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Source {
    /// A service's id for its output; `<service>/<file>` for a file.
    pub id: String,
    /// How it's shown: the service's name, and the file's for a file.
    pub name: String,
    pub kind: SourceKind,
    /// The file, for [`SourceKind::File`].
    #[serde(skip)]
    pub path: Option<PathBuf>,
}

/// The log files Rezure's services write instead of (or besides) their
/// output: nginx's `error.log` (its stderr only carries startup errors),
/// and SQL Server LocalDB's, which writes no output Rezure can read at all.
/// A file that isn't there yet is still listed, and reads as empty.
fn file_sources() -> Vec<Source> {
    let nginx = crate::services::vhosts::nginx_runtime_dir()
        .ok()
        .map(|dir| dir.join("logs").join("error.log"));
    let localdb = crate::services::localdb_health::error_log_path();
    [
        ("nginx/error.log", "Nginx error.log", nginx),
        (
            "sqlserver/error.log",
            "SQL Server LocalDB error.log",
            localdb,
        ),
    ]
    .into_iter()
    .filter_map(|(id, name, path)| {
        Some(Source {
            id: id.to_string(),
            name: name.to_string(),
            kind: SourceKind::File,
            path: Some(path?),
        })
    })
    .collect()
}

/// Every log there is to read: each service's output (and that of any
/// source still in the buffers whose service is gone, such as a removed dev
/// server), then the log files. SQL Server LocalDB has no output of its own,
/// only its file.
pub fn sources(ctx: &Ctx) -> Vec<Source> {
    let mut list: Vec<Source> = ctx
        .services
        .handles()
        .into_iter()
        .filter(|service| service.id() != crate::services::mssql_localdb::SERVICE_ID)
        .map(|service| Source {
            id: service.id().to_string(),
            name: service.info().name,
            kind: SourceKind::Output,
            path: None,
        })
        .collect();
    for id in ctx.logs.sources() {
        if !list.iter().any(|source| source.id == id) {
            list.push(Source {
                name: id.clone(),
                id,
                kind: SourceKind::Output,
                path: None,
            });
        }
    }
    list.extend(file_sources());
    list
}

/// The source `query` names: its id, or its name ignoring case. Anything
/// else is [`AppError::InvalidChoice`] listing every source.
pub fn resolve_source(ctx: &Ctx, query: &str) -> Result<Source, AppError> {
    resolve_among(query, sources(ctx))
}

fn resolve_among(query: &str, sources: Vec<Source>) -> Result<Source, AppError> {
    let choices = sources
        .into_iter()
        .map(|source| Choice::new(source.id.clone(), source.name.clone(), source))
        .collect();
    resolve::by_name("log source", query, choices, |value, available| {
        AppError::InvalidChoice {
            what: "log source".to_string(),
            value,
            available,
        }
    })
}

/// The last `lines` lines (at most [`CAPACITY`]) of the source `source`
/// names, or of every service's output together when `None` — what the
/// Logs page loads before carrying on from [`LOG_EVENT`]. Oldest first.
pub fn backlog(ctx: &Ctx, source: Option<&str>, lines: usize) -> Result<Vec<LogLine>, AppError> {
    let lines = lines.clamp(1, CAPACITY);
    let Some(query) = source else {
        return Ok(ctx.logs.backlog(None, lines));
    };
    let source = resolve_source(ctx, query)?;
    match (&source.kind, &source.path) {
        (SourceKind::File, Some(path)) => read_file_tail(&source.id, path, lines),
        _ => Ok(ctx.logs.backlog(Some(&source.id), lines)),
    }
}

/// The last `lines` non-empty lines of the log file at `path`, as source
/// `id`. A file that isn't there reads as empty.
fn read_file_tail(id: &str, path: &Path, lines: usize) -> Result<Vec<LogLine>, AppError> {
    let (bytes, at, cut) = match read_end(path) {
        Ok(read) => read,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => {
            return Err(AppError::Io(format!(
                "could not read {}: {err}",
                path.display()
            )))
        }
    };

    let text = crate::services::localdb_health::decode_log(&bytes);
    let mut found: Vec<&str> = text.lines().collect();
    // Reading from the middle of the file starts partway through a line.
    if cut && !found.is_empty() {
        found.remove(0);
    }
    let found: Vec<&str> = found
        .into_iter()
        .filter(|line| !line.trim().is_empty())
        .collect();
    let skip = found.len().saturating_sub(lines);
    Ok(found[skip..]
        .iter()
        .enumerate()
        .map(|(index, text)| LogLine {
            seq: index as u64 + 1,
            at,
            source: id.to_string(),
            stream: LogStream::File,
            level: classify(text),
            text: (*text).to_string(),
        })
        .collect())
}

/// The last [`FILE_TAIL_BYTES`] of the file at `path` (byte order mark
/// kept in front), when it was last written, and whether that cut the file
/// short.
fn read_end(path: &Path) -> std::io::Result<(Vec<u8>, u64, bool)> {
    let mut file = File::open(path)?;
    let meta = file.metadata()?;
    let at = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0);

    // SQL Server writes UTF-16 with a byte order mark; nginx, UTF-8.
    let mut bom = [0u8; 2];
    let utf16 = file.read(&mut bom)? == 2 && bom == [0xFF, 0xFE];
    let first = if utf16 { 2 } else { 0 };
    let mut start = meta.len().saturating_sub(FILE_TAIL_BYTES).max(first);
    if utf16 {
        // Whole UTF-16 units.
        start -= start % 2;
    }
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = if utf16 { vec![0xFF, 0xFE] } else { Vec::new() };
    file.read_to_end(&mut bytes)?;
    Ok((bytes, at, start > first))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::services::ServiceManager;

    fn texts(lines: &[LogLine]) -> Vec<&str> {
        lines.iter().map(|line| line.text.as_str()).collect()
    }

    #[test]
    fn each_source_rolls_over_at_its_own_capacity() {
        let logs = Logs::with_capacity(3);
        logs.push("db", LogStream::Stderr, "starting");
        for n in 1..=5 {
            logs.push("dev-app", LogStream::Stdout, &format!("line {n}"));
        }

        assert_eq!(
            texts(&logs.backlog(Some("dev-app"), 10)),
            ["line 3", "line 4", "line 5"],
        );
        // The chatty source never pushed out the quiet one's line.
        assert_eq!(texts(&logs.backlog(Some("db"), 10)), ["starting"]);
    }

    #[test]
    fn the_default_capacity_is_a_thousand_lines_per_source() {
        let logs = Logs::new();
        for n in 1..=CAPACITY + 5 {
            logs.push("nginx", LogStream::Stdout, &format!("line {n}"));
        }
        let kept = logs.backlog(Some("nginx"), usize::MAX);
        assert_eq!(kept.len(), CAPACITY);
        assert_eq!(kept[0].text, "line 6");
    }

    #[test]
    fn the_backlog_of_every_source_is_in_the_order_written() {
        let logs = Logs::new();
        logs.push("nginx", LogStream::Stderr, "a");
        logs.push("php", LogStream::Stdout, "b");
        logs.push("nginx", LogStream::Stderr, "c");
        logs.push("mariadb", LogStream::Stderr, "d");
        logs.push("php", LogStream::Stdout, "e");

        let all = logs.backlog(None, 10);
        assert_eq!(texts(&all), ["a", "b", "c", "d", "e"]);
        assert!(all.windows(2).all(|pair| pair[0].seq < pair[1].seq));
        // The last lines, still oldest first.
        assert_eq!(texts(&logs.backlog(None, 2)), ["d", "e"]);
        assert_eq!(texts(&logs.backlog(Some("php"), 10)), ["b", "e"]);
        assert!(logs.backlog(Some("postgres"), 10).is_empty());
    }

    #[test]
    fn after_gives_only_what_came_later() {
        let logs = Logs::new();
        logs.push("dev-app", LogStream::Stdout, "old run");
        logs.push("php", LogStream::Stdout, "other");
        let mark = logs.last_seq();
        logs.push("dev-app", LogStream::Stderr, "new run");

        assert_eq!(texts(&logs.after(Some("dev-app"), mark)), ["new run"]);
        assert_eq!(texts(&logs.after(None, 0)), ["old run", "other", "new run"]);
    }

    #[test]
    fn a_line_never_goes_back_in_time() {
        let logs = Logs::new();
        let first = logs.push_at("php", LogStream::Stdout, "a", 2_000);
        let second = logs.push_at("php", LogStream::Stdout, "b", 1_000);
        assert_eq!(first.at, 2_000);
        assert_eq!(second.at, 2_000);
        assert_eq!(second.seq, first.seq + 1);
    }

    #[test]
    fn a_line_is_sent_with_its_level_worked_out() {
        let line = Logs::new().push("nginx", LogStream::Stderr, "[emerg] bind() failed");
        assert_eq!(
            serde_json::to_value(&line).unwrap(),
            json!({
                "seq": 1,
                "at": line.at,
                "source": "nginx",
                "stream": "stderr",
                "level": "error",
                "text": "[emerg] bind() failed",
            }),
        );
    }

    /// Lines the services really write, each with the level the frontend's
    /// `classify` gave it before TahapFND-12 (checked by running that
    /// function on the same lines).
    #[test]
    fn levels_match_what_the_frontend_showed() {
        let cases = [
            // nginx
            (r#"2026/11/30 10:00:00 [emerg] 1234#5678: bind() to 0.0.0.0:80 failed (10013: An attempt was made to access a socket in a way forbidden by its access permissions)"#, Level::Error),
            (r#"2026/11/30 10:00:00 [warn] 1234#5678: conflicting server name "app.test" on 0.0.0.0:80, ignored"#, Level::Warn),
            (r#"2026/11/30 10:00:00 [notice] 1234#5678: signal process started"#, Level::Info),
            (r#"2026/11/30 10:00:00 [crit] 1234#5678: *1 SSL_do_handshake() failed"#, Level::Error),
            // PHP
            ("PHP Warning:  Undefined variable $x in C:\\www\\app\\index.php on line 3", Level::Warn),
            ("PHP Fatal error:  Uncaught Error: Call to undefined function foo()", Level::Error),
            ("PHP Parse error:  syntax error, unexpected token \"}\"", Level::Error),
            ("PHP Deprecated:  Creation of dynamic property is deprecated", Level::Warn),
            ("PHP Notice:  Only variables should be passed by reference", Level::Info),
            ("[30-Nov-2026 10:00:00 UTC] PHP Warning:  include(): Failed opening", Level::Warn),
            // MariaDB
            ("2026-11-30 10:00:00 0 [Note] mysqld: ready for connections.", Level::Info),
            ("2026-11-30 10:00:00 5 [Warning] Aborted connection 5 to db: 'app' user: 'root' host: 'localhost' (Got an error reading communication packets)", Level::Warn),
            ("2026-11-30 10:00:00 0 [ERROR] Can't start server: Bind on TCP/IP port. Got error: 10048", Level::Error),
            ("2026-11-30 10:00:00 0 [System] InnoDB initialization has ended.", Level::Info),
            // PostgreSQL
            ("2026-11-30 10:00:00.000 WIB [1234] LOG:  database system is ready to accept connections", Level::Info),
            ("2026-11-30 10:00:00.000 WIB [1234] WARNING:  could not flush dirty data", Level::Warn),
            ("2026-11-30 10:00:00.000 WIB [1234] FATAL:  password authentication failed for user \"app\"", Level::Error),
            ("2026-11-30 10:00:00.000 WIB [1234] DEBUG1:  checkpoint starting", Level::Info),
            ("2026-11-30 10:00:00.000 WIB [1234] ERROR:  relation \"users\" does not exist", Level::Error),
            // Mailpit
            ("time=\"2026/11/30 10:00:00\" level=info msg=\"[smtpd] starting on [::]:1025\"", Level::Info),
            ("time=\"2026/11/30 10:00:00\" level=warning msg=\"error parsing message\"", Level::Warn),
            ("time=\"2026/11/30 10:00:00\" level=error msg=\"listen tcp: bind\"", Level::Error),
            // Redis
            ("12345:M 03 Dec 2026 10:00:00.123 * Ready to accept connections tcp", Level::Info),
            ("12345:C 03 Dec 2026 10:00:00.120 # Warning: no config file specified, using the default config.", Level::Warn),
            ("12345:M 03 Dec 2026 10:00:00.123 # WARNING: The TCP backlog setting of 511 cannot be enforced", Level::Warn),
            ("12345:M 03 Dec 2026 10:00:01.000 # Failed opening the temp RDB file temp-12345.rdb (in server root dir C:\\rezure\\data\\redis) for saving: Permission denied", Level::Error),
            ("12345:M 03 Dec 2026 10:00:02.000 * Background saving error handled by retry", Level::Info),
            ("12345:M 03 Dec 2026 10:00:02.000 - Accepted 127.0.0.1:50000", Level::Info),
            ("701:M 03 Dec 2026 23:00:36.141 # WARNING: Redis does not require authentication. Redis will accept connections from any local client.", Level::Info),
            ("701:M 03 Dec 2026 23:00:36.350 # Redis is now ready to exit, bye bye...", Level::Info),
            // Nothing declared: the plain search.
            ("Error: Cannot find module 'vite'", Level::Error),
            ("npm WARN deprecated inflight@1.0.6", Level::Warn),
            ("  VITE v5.4.0  ready in 300 ms", Level::Info),
            ("Fatal: something broke", Level::Error),
            ("", Level::Info),
            // Edges of the declared forms.
            ("[[error] nested", Level::Error),
            ("[errors] are not a level, but the word is", Level::Error),
            ("xPHP Warning: not at a word boundary", Level::Warn),
            ("PHP Warnings: not the whole word", Level::Warn),
            ("level=warnings is not a level", Level::Warn),
            ("XERROR: not at a word boundary, LOG: is", Level::Info),
            ("ERROR:no space after the colon", Level::Error),
            ("error: lower case is no PostgreSQL level", Level::Error),
            ("a [Warning] declared before an ERROR: wins", Level::Warn),
            ("PHP Notice: before a [error] loses to the bracket", Level::Error),
            ("ünïcödé [warn] still found", Level::Warn),
        ];
        let wrong: Vec<String> = cases
            .iter()
            .filter(|(line, level)| classify(line) != *level)
            .map(|(line, level)| format!("{line:?}: {:?}, expected {level:?}", classify(line)))
            .collect();
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    fn source(id: &str, name: &str, kind: SourceKind) -> Source {
        Source {
            id: id.to_string(),
            name: name.to_string(),
            kind,
            path: None,
        }
    }

    #[test]
    fn a_source_is_found_by_id_or_name_and_a_wrong_one_lists_the_rest() {
        let list = || {
            vec![
                source("mariadb", "MariaDB", SourceKind::Output),
                source("nginx/error.log", "Nginx error.log", SourceKind::File),
            ]
        };
        assert_eq!(resolve_among("mariadb", list()).unwrap().id, "mariadb");
        assert_eq!(resolve_among("MariaDB", list()).unwrap().id, "mariadb");
        assert_eq!(
            resolve_among("nginx error.LOG", list()).unwrap().id,
            "nginx/error.log"
        );

        let err = resolve_among("redis", list()).unwrap_err();
        assert!(matches!(err, AppError::InvalidChoice { .. }));
        assert_eq!(
            err.to_string(),
            "redis isn't a log source - choose one of: MariaDB (mariadb), Nginx error.log (nginx/error.log)",
        );
    }

    #[test]
    fn sources_list_each_service_any_leftover_buffer_and_the_files() {
        let (ctx, _) = Ctx::for_test(ServiceManager::new(Vec::new()));
        ctx.logs.push("dev-gone", LogStream::Stdout, "still here");
        let list = sources(&ctx);
        let ids: Vec<&str> = list.iter().map(|source| source.id.as_str()).collect();
        assert!(ids.contains(&"dev-gone"));
        assert!(list
            .iter()
            .filter(|source| source.kind == SourceKind::File)
            .all(|source| source.path.is_some() && source.id.contains('/')));
    }

    #[test]
    fn the_backlog_without_a_source_is_every_line_and_lines_are_capped() {
        let (ctx, _) = Ctx::for_test(ServiceManager::new(Vec::new()));
        ctx.logs.push("nginx", LogStream::Stderr, "a");
        ctx.logs.push("dev-app", LogStream::Stdout, "b");
        assert_eq!(texts(&backlog(&ctx, None, 1000).unwrap()), ["a", "b"]);
        // `0` still asks for something: one line, not none.
        assert_eq!(texts(&backlog(&ctx, None, 0).unwrap()), ["b"]);
        assert_eq!(texts(&backlog(&ctx, Some("dev-app"), 10).unwrap()), ["b"]);
        assert!(matches!(
            backlog(&ctx, Some("nope"), 10),
            Err(AppError::InvalidChoice { .. })
        ));
    }

    fn temp_file(name: &str, bytes: &[u8]) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("rezure-logs-test-{}-{name}", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn a_log_file_reads_as_its_last_lines() {
        let path = temp_file(
            "nginx.log",
            b"2026/11/30 [notice] 1#1: start\r\n\r\n2026/11/30 [error] 1#1: open() failed\r\n",
        );
        let lines = read_file_tail("nginx/error.log", &path, 10).unwrap();
        assert_eq!(
            texts(&lines),
            [
                "2026/11/30 [notice] 1#1: start",
                "2026/11/30 [error] 1#1: open() failed"
            ],
        );
        assert_eq!(lines[1].level, Level::Error);
        assert_eq!(lines[1].stream, LogStream::File);
        assert_eq!(lines[1].seq, 2);
        assert_eq!(
            texts(&read_file_tail("nginx/error.log", &path, 1).unwrap()),
            ["2026/11/30 [error] 1#1: open() failed"],
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_utf16_log_file_is_decoded_and_a_missing_one_is_empty() {
        let mut bytes = vec![0xFF, 0xFE];
        for unit in
            "2026-11-30 Server is listening\r\nError: 17204, Severity: 16\r\n".encode_utf16()
        {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        let path = temp_file("localdb.log", &bytes);
        let lines = read_file_tail("sqlserver/error.log", &path, 10).unwrap();
        assert_eq!(
            texts(&lines),
            [
                "2026-11-30 Server is listening",
                "Error: 17204, Severity: 16"
            ],
        );
        let _ = std::fs::remove_file(&path);

        assert!(read_file_tail("x", &path, 10).unwrap().is_empty());
    }

    #[test]
    fn a_large_log_file_is_read_from_its_end_without_a_broken_first_line() {
        let mut text = String::new();
        let mut n = 0;
        while text.len() < (FILE_TAIL_BYTES as usize) * 2 {
            n += 1;
            text.push_str(&format!("line {n} of a long nginx error log\n"));
        }
        let path = temp_file("big.log", text.as_bytes());
        let lines = read_file_tail("nginx/error.log", &path, CAPACITY).unwrap();
        assert_eq!(lines.len(), CAPACITY);
        assert_eq!(
            lines.last().unwrap().text,
            format!("line {n} of a long nginx error log")
        );
        assert!(lines
            .iter()
            .all(|line| line.text.starts_with("line ") && line.text.ends_with(" log")));
        let _ = std::fs::remove_file(&path);
    }
}
