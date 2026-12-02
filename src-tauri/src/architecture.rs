//! The architecture rules a test can check, run by every `cargo test --lib`
//! (TahapFND-14 in `docs/v3/rezure-app-v3.8-phases-tasks.md`).
//!
//! Each rule reads the crate's own source, with comments, string and char
//! literals blanked out and every `#[cfg(test)]` item (and file) left out,
//! so a rule only ever sees code that ships:
//!
//! - `services/` (and everything else outside `commands/`) never reaches
//!   into `commands/`. `lib.rs` names commands only to register them.
//! - No `lock().unwrap()` outside tests: use `utils::sync::lock`.
//! - Commands are doors: they never name `ServiceManager`, `SettingsState`
//!   or `DbState` (an action function gets those through `Ctx`), and record
//!   no telemetry.
//! - MCP tools are doors too (v3.9 target rule 1): `services/mcp/tools`
//!   takes no `ops_lock` key, records no activity, and touches no file or
//!   process itself.
//!
//! A failure lists every offending `file:line`, so it can be fixed in one go.
//!
//! The MCP registries are checked here as well, from the tables themselves
//! rather than the source (TahapMCP-14 in
//! `docs/v3/rezure-app-v3.9-phases-tasks.md`): every tool and prompt has a
//! real level, a tool's annotations agree with its level, and no tool or
//! prompt takes an argument that reads like approval (v3.9 target rule 4).

use std::fs;
use std::path::{Path, PathBuf};

/// One `.rs` file of the crate, as the rules see it.
struct Source {
    /// Relative to `src/`, with `/` separators: `services/php.rs`.
    path: String,
    /// The file with comments, literals and `#[cfg(test)]` items blanked
    /// to spaces. Newlines are kept, so offsets map to the same lines.
    code: String,
}

impl Source {
    fn line_of(&self, offset: usize) -> usize {
        self.code[..offset].matches('\n').count() + 1
    }

    fn at(&self, offset: usize) -> String {
        format!("{}:{}", self.path, self.line_of(offset))
    }
}

fn src_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src")
}

/// Every non-test `.rs` file under `src/`, ready for the rules. A file
/// whose `mod` is declared under `#[cfg(test)]` is left out entirely.
fn sources() -> Vec<Source> {
    let root = src_dir();
    let mut files = Vec::new();
    collect(&root, &mut files);
    files.sort();

    let mut test_only = Vec::new();
    let mut parsed = Vec::new();
    for file in &files {
        let path = relative(&root, file);
        let raw = fs::read_to_string(file).unwrap_or_else(|e| panic!("reading {path}: {e}"));
        let stripped = strip(&raw);
        let (code, test_mods) = blank_test_items(&stripped);
        for name in test_mods {
            let dir = child_dir(&path);
            test_only.push(format!("{dir}{name}.rs"));
            test_only.push(format!("{dir}{name}/"));
        }
        parsed.push(Source { path, code });
    }
    parsed
        .into_iter()
        .filter(|source| {
            !test_only
                .iter()
                .any(|skip| source.path == *skip || source.path.starts_with(skip.as_str()))
        })
        .collect()
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap_or_else(|e| panic!("listing {}: {e}", dir.display())) {
        let path = entry.expect("a directory entry").path();
        if path.is_dir() {
            collect(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

fn relative(root: &Path, file: &Path) -> String {
    file.strip_prefix(root)
        .expect("a file under src/")
        .to_string_lossy()
        .replace('\\', "/")
}

/// The folder a file's `mod child;` declarations live in: `services/` for
/// `services/mod.rs`, `services/projects/` for `services/projects.rs`, and
/// the crate root for `lib.rs`.
fn child_dir(path: &str) -> String {
    let (dir, file) = match path.rsplit_once('/') {
        Some((dir, file)) => (format!("{dir}/"), file),
        None => (String::new(), path),
    };
    match file {
        "mod.rs" | "lib.rs" | "main.rs" => dir,
        other => format!("{dir}{}/", other.trim_end_matches(".rs")),
    }
}

// ------------------------------------------------------------------ lexing

/// `src` with every comment and the inside of every string, raw string and
/// char literal replaced by spaces (one per character), newlines kept.
/// Lifetimes stay as they are. Enough of Rust's lexer for the rules here, not more.
fn strip(src: &str) -> String {
    let chars: Vec<char> = src.chars().collect();
    let mut out: Vec<char> = Vec::with_capacity(chars.len());
    let blank = |c: char| if c == '\n' { '\n' } else { ' ' };
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        if c == '/' && next == Some('/') {
            while i < chars.len() && chars[i] != '\n' {
                out.push(' ');
                i += 1;
            }
        } else if c == '/' && next == Some('*') {
            let mut depth = 0;
            while i < chars.len() {
                if chars[i] == '/' && chars.get(i + 1) == Some(&'*') {
                    depth += 1;
                    out.extend([' ', ' ']);
                    i += 2;
                } else if chars[i] == '*' && chars.get(i + 1) == Some(&'/') {
                    depth -= 1;
                    out.extend([' ', ' ']);
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    out.push(blank(chars[i]));
                    i += 1;
                }
            }
        } else if c == 'r'
            && matches!(next, Some('"') | Some('#'))
            && (i == 0
                || !ident(chars[i - 1])
                || (chars[i - 1] == 'b' && (i < 2 || !ident(chars[i - 2]))))
            && raw_string_hashes(&chars, i + 1).is_some()
        {
            let hashes = raw_string_hashes(&chars, i + 1).unwrap_or(0);
            // `r`, the hashes and the opening quote stay.
            for _ in 0..hashes + 2 {
                out.push(chars[i]);
                i += 1;
            }
            loop {
                if i >= chars.len() {
                    break;
                }
                if chars[i] == '"' && (1..=hashes).all(|k| chars.get(i + k) == Some(&'#')) {
                    for _ in 0..hashes + 1 {
                        out.push(chars[i]);
                        i += 1;
                    }
                    break;
                }
                out.push(blank(chars[i]));
                i += 1;
            }
        } else if c == '"' {
            out.push('"');
            i += 1;
            while i < chars.len() && chars[i] != '"' {
                if chars[i] == '\\' && i + 1 < chars.len() {
                    out.push(' ');
                    i += 1;
                }
                out.push(blank(chars[i]));
                i += 1;
            }
            if i < chars.len() {
                out.push('"');
                i += 1;
            }
        } else if c == '\'' {
            let close = if next == Some('\\') {
                // Past the backslash and the character it escapes, which
                // may itself be a quote: `'\''`.
                (i + 3..chars.len()).find(|&k| chars[k] == '\'')
            } else if chars.get(i + 2) == Some(&'\'') {
                Some(i + 2)
            } else {
                None // a lifetime
            };
            match close {
                Some(end) => {
                    out.push('\'');
                    out.extend((i + 1..end).map(|_| ' '));
                    out.push('\'');
                    i = end + 1;
                }
                None => {
                    out.push(c);
                    i += 1;
                }
            }
        } else {
            out.push(c);
            i += 1;
        }
    }
    out.into_iter().collect()
}

/// If a raw string starts at `at` (`#…#"` or `"`), how many `#` it has.
fn raw_string_hashes(chars: &[char], at: usize) -> Option<usize> {
    let hashes = chars[at..].iter().take_while(|&&c| c == '#').count();
    (chars.get(at + hashes) == Some(&'"')).then_some(hashes)
}

const CFG_TEST: &str = "#[cfg(test)]";

/// `code` (already [`strip`]ped) with every item under `#[cfg(test)]`
/// blanked, and the names of the `mod name;` declarations among them —
/// whole files that only exist in tests.
fn blank_test_items(code: &str) -> (String, Vec<String>) {
    let mut out: Vec<u8> = code.as_bytes().to_vec();
    let mut test_mods = Vec::new();
    let mut from = 0;
    while let Some(found) = code[from..].find(CFG_TEST) {
        let start = from + found;
        let end = item_end(code, start + CFG_TEST.len());
        let item = &code[start + CFG_TEST.len()..end];
        if let Some(name) = declared_mod(item) {
            test_mods.push(name);
        }
        for byte in &mut out[start..end] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
        from = end.max(start + 1);
    }
    // Each blanked range starts at `#` and ends at `;` or `}`, so it holds
    // whole characters only: the text stays valid UTF-8.
    (String::from_utf8_lossy(&out).into_owned(), test_mods)
}

/// Where the item starting after an attribute at `from` ends (exclusive):
/// past further attributes, then at its `;` or the `}` closing its body.
fn item_end(code: &str, from: usize) -> usize {
    let bytes = code.as_bytes();
    let mut i = from;
    loop {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if bytes.get(i) == Some(&b'#') && bytes.get(i + 1) == Some(&b'[') {
            i = matching(bytes, i + 1).map_or(bytes.len(), |close| close + 1);
        } else {
            break;
        }
    }

    let words: Vec<&str> = code[i..]
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|w| !w.is_empty())
        .take(4)
        .collect();
    let keyword = words
        .iter()
        .find(|w| {
            !matches!(
                **w,
                "pub" | "crate" | "super" | "async" | "unsafe" | "extern"
            )
        })
        .copied()
        .unwrap_or("");
    let ends_with_semicolon = matches!(keyword, "use" | "const" | "static" | "type" | "let");

    let mut depth = 0i32;
    while i < bytes.len() {
        match bytes[i] {
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth -= 1,
            b'{' if depth == 0 && !ends_with_semicolon => {
                return matching(bytes, i).map_or(bytes.len(), |close| close + 1);
            }
            b'{' => depth += 1,
            b'}' => depth -= 1,
            b';' if depth == 0 => return i + 1,
            _ => {}
        }
        i += 1;
    }
    bytes.len()
}

/// The index of the bracket closing the one at `open`.
fn matching(bytes: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0i32;
    for (k, &b) in bytes.iter().enumerate().skip(open) {
        match b {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(k);
                }
            }
            _ => {}
        }
    }
    None
}

/// `name` for an item that is `[pub] mod name;`.
fn declared_mod(item: &str) -> Option<String> {
    let item = item.trim();
    let rest = item
        .strip_prefix("pub(crate) ")
        .or_else(|| item.strip_prefix("pub "))
        .unwrap_or(item)
        .trim_start();
    let name = rest.strip_prefix("mod ")?.trim().strip_suffix(';')?.trim();
    name.chars()
        .all(|c| c.is_alphanumeric() || c == '_')
        .then(|| name.to_string())
}

// ------------------------------------------------------------------ matching

/// Every offset in `code` where `pattern` appears, whitespace between its
/// tokens ignored (`pattern` is written without any).
fn find_spaced(code: &str, pattern: &str) -> Vec<usize> {
    let bytes = code.as_bytes();
    let pattern = pattern.as_bytes();
    let mut found = Vec::new();
    for start in 0..bytes.len() {
        if bytes[start] != pattern[0] {
            continue;
        }
        let (mut i, mut k) = (start, 0);
        while k < pattern.len() && i < bytes.len() {
            if bytes[i].is_ascii_whitespace() {
                i += 1;
            } else if bytes[i] == pattern[k] {
                i += 1;
                k += 1;
            } else {
                break;
            }
        }
        if k == pattern.len() {
            found.push(start);
        }
    }
    found
}

/// Every offset where `word` appears as a whole identifier.
fn find_word(code: &str, word: &str) -> Vec<usize> {
    let ident = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let bytes = code.as_bytes();
    code.match_indices(word)
        .map(|(at, _)| at)
        .filter(|&at| {
            let before = at.checked_sub(1).map(|k| bytes[k]);
            let after = bytes.get(at + word.len()).copied();
            !before.is_some_and(ident) && !after.is_some_and(ident)
        })
        .collect()
}

fn assert_none(rule: &str, offenders: Vec<String>) {
    assert!(
        offenders.is_empty(),
        "{rule}:\n  {}",
        offenders.join("\n  ")
    );
}

/// `lib.rs` with the `generate_handler![…]` list and `mod commands;`
/// blanked: the only two places it may name `commands`.
fn without_registration(code: &str) -> String {
    let mut code = code.to_string();
    if let Some(at) = code.find("generate_handler!") {
        let open = at + code[at..].find('[').expect("generate_handler![");
        let close = matching(code.as_bytes(), open).expect("a closed handler list");
        code.replace_range(open..=close, &" ".repeat(close - open + 1));
    }
    code.replacen("mod commands;", "             ", 1)
}

// ------------------------------------------------------------------ rules

/// Aturan target 2: `services/` never depends on `commands/`, nor does
/// anything else but `lib.rs` registering the handlers.
#[test]
fn nothing_outside_commands_reaches_into_them() {
    let mut offenders = Vec::new();
    for source in sources() {
        if source.path.starts_with("commands/") || source.path == "architecture.rs" {
            continue;
        }
        let code = if source.path == "lib.rs" {
            without_registration(&source.code)
        } else {
            source.code.clone()
        };
        offenders.extend(
            find_word(&code, "commands")
                .into_iter()
                .map(|at| source.at(at)),
        );
    }
    assert_none(
        "only commands/ and lib.rs's handler list may name `commands` — move the logic into services/",
        offenders,
    );
}

/// TahapFND-01: a poisoned lock is recovered, not turned into a panic in
/// every later caller.
#[test]
fn no_lock_unwrap_outside_tests() {
    let patterns = [
        ".lock().unwrap()",
        ".lock().expect(",
        ".read().unwrap()",
        ".read().expect(",
        ".write().unwrap()",
        ".write().expect(",
    ];
    let mut offenders = Vec::new();
    for source in sources() {
        if source.path == "architecture.rs" {
            continue;
        }
        for pattern in patterns {
            offenders.extend(
                find_spaced(&source.code, pattern)
                    .into_iter()
                    .map(|at| format!("{}  {pattern}", source.at(at))),
            );
        }
    }
    assert_none(
        "use utils::sync::lock instead of unwrapping a lock outside tests",
        offenders,
    );
}

/// Aturan target 1: a command takes the managed state through `Ctx`, never
/// directly, and leaves telemetry to the action function it calls.
#[test]
fn commands_are_doors() {
    let telemetry = ["telemetry::record", "record_telemetry(", "record_error("];
    let mut offenders = Vec::new();
    for source in sources() {
        if !source.path.starts_with("commands/") {
            continue;
        }
        for state in ["ServiceManager", "SettingsState", "DbState"] {
            offenders.extend(
                find_word(&source.code, state)
                    .into_iter()
                    .map(|at| format!("{}  {state}", source.at(at))),
            );
        }
        for pattern in telemetry {
            offenders.extend(
                find_spaced(&source.code, pattern)
                    .into_iter()
                    .map(|at| format!("{}  {pattern}", source.at(at))),
            );
        }
    }
    assert_none(
        "a command calls one action function with a Ctx; state and telemetry belong to the action",
        offenders,
    );
}

/// Whether `path` is part of the MCP tools: `services/mcp/tools.rs` and
/// everything under `services/mcp/tools/`.
fn is_mcp_tool_file(path: &str) -> bool {
    path == "services/mcp/tools.rs" || path.starts_with("services/mcp/tools/")
}

/// Identifiers an MCP tool never names: the lock, recording activity, the
/// filesystem and processes. Whole identifiers, so `std::fs`, `tokio::fs`
/// and a `use std::fs;` then `fs::read` are all caught, and `process` covers
/// `std::process`, `tokio::process` and Rezure's own `services::process`.
const TOOL_FORBIDDEN_WORDS: &[&str] = &[
    "ops_lock",
    "OpsLock",
    "acquire",
    "record_activity",
    "fs",
    "process",
    "Command",
];

/// The same, as paths: `lifecycle::record` records activity.
const TOOL_FORBIDDEN_PATHS: &[&str] = &["lifecycle::record("];

/// Every place in `source` that breaks v3.9 target rule 1, as
/// `file:line  what`.
fn tool_door_offenders(source: &Source) -> Vec<String> {
    let mut offenders = Vec::new();
    for word in TOOL_FORBIDDEN_WORDS {
        offenders.extend(
            find_word(&source.code, word)
                .into_iter()
                .map(|at| (at, word.to_string())),
        );
    }
    for path in TOOL_FORBIDDEN_PATHS {
        offenders.extend(
            find_spaced(&source.code, path)
                .into_iter()
                .map(|at| (at, path.to_string())),
        );
    }
    offenders.sort();
    offenders
        .into_iter()
        .map(|(at, what)| format!("{}  {what}", source.at(at)))
        .collect()
}

/// v3.9 target rule 1: an MCP tool takes the arguments, resolves them,
/// calls one action or read function and shapes the result. The lock, the
/// activity stream, files and processes are that function's business.
#[test]
fn mcp_tools_are_doors() {
    let mut offenders = Vec::new();
    let mut checked = 0;
    for source in sources() {
        if is_mcp_tool_file(&source.path) {
            checked += 1;
            offenders.extend(tool_door_offenders(&source));
        }
    }
    assert!(
        checked >= 5,
        "the MCP tools moved: only {checked} files matched services/mcp/tools"
    );
    assert_none(
        "an MCP tool calls one function in services/, which takes the lock, records the \
         activity and touches files and processes — move this there",
        offenders,
    );
}

// ------------------------------------------------------------------ the MCP registries

mod mcp_registry {
    use serde_json::Value;

    use crate::services::mcp::access::Level;
    use crate::services::mcp::{prompts, tools};

    /// Words that, as part of an argument's name, would let the AI app
    /// grant itself an approval or skip one (v3.9 target rule 4). Matched
    /// against each `_`-separated part, any case: `confirm`, `force_drop`,
    /// `skip_approval`, `i_am_sure` all hit.
    const APPROVAL_WORDS: &[&str] = &[
        "confirm",
        "confirmed",
        "confirmation",
        "approve",
        "approved",
        "approval",
        "force",
        "forced",
        "consent",
        "acknowledge",
        "acknowledged",
        "ack",
        "authorize",
        "authorized",
        "yes",
        "sure",
        "bypass",
        "skip",
        "override",
        "unsafe",
        "dangerously",
    ];

    fn reads_like_approval(name: &str) -> bool {
        name.to_lowercase()
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|part| APPROVAL_WORDS.contains(&part))
    }

    /// Every property name in a JSON Schema, nested ones included, with
    /// its path: `settings.notifyOnCrash`.
    fn property_names(schema: &Value, prefix: &str, out: &mut Vec<String>) {
        if let Some(properties) = schema.get("properties").and_then(Value::as_object) {
            for (name, inner) in properties {
                let path = format!("{prefix}{name}");
                out.push(path.clone());
                property_names(inner, &format!("{path}."), out);
            }
        }
        if let Some(items) = schema.get("items") {
            property_names(items, prefix, out);
        }
    }

    /// v3.9 target rule 3: one table says where each tool sits, and what it
    /// says hangs together.
    #[test]
    fn every_tool_has_a_level_and_annotations_that_agree_with_it() {
        let mut offenders = Vec::new();
        for tool in tools::REGISTRY {
            let meta = &tool.meta;
            let hints = &meta.annotations;
            let name = tool.name;
            if meta.min_level == Level::Off {
                offenders.push(format!("{name}: min_level is Off - name a real level"));
            }
            let level_1 = meta.min_level == Level::ReadOnly;
            if level_1 != hints.read_only {
                offenders.push(format!(
                    "{name}: readOnlyHint is {} at {:?} - Read-only tools, and only they, \
                     change nothing",
                    hints.read_only, meta.min_level
                ));
            }
            if hints.read_only && hints.destructive {
                offenders.push(format!("{name}: read-only and destructive at once"));
            }
            if level_1 && meta.needs_approval_below.is_some() {
                offenders.push(format!(
                    "{name}: a Read-only tool asks for approval - it can't change anything"
                ));
            }
            if let Some(free_from) = meta.needs_approval_below {
                if !hints.destructive {
                    offenders.push(format!(
                        "{name}: needs approval but isn't marked destructiveHint"
                    ));
                }
                if free_from <= meta.min_level {
                    offenders.push(format!(
                        "{name}: approval below {free_from:?} never applies from {:?}",
                        meta.min_level
                    ));
                }
                if tool.summary.is_none() {
                    offenders.push(format!(
                        "{name}: needs approval but has no summary to ask with"
                    ));
                }
            } else if tool.summary.is_some() {
                offenders.push(format!(
                    "{name}: has an approval summary but never asks for approval"
                ));
            }
        }
        for tool in tools::destructive::TOOLS {
            if !tool.meta.annotations.destructive || tool.meta.needs_approval_below.is_none() {
                offenders.push(format!(
                    "{}: in tools/destructive.rs but not destructive with approval",
                    tool.name
                ));
            }
        }
        super::assert_none("the MCP tool registry disagrees with itself", offenders);
    }

    /// v3.9 target rule 4: approval only ever comes from the user, through
    /// the AI app's form or Rezure's dialog — never from an argument.
    #[test]
    fn no_tool_or_prompt_takes_an_approval_argument() {
        let mut offenders = Vec::new();
        for tool in tools::REGISTRY {
            let mut names = Vec::new();
            property_names(&(tool.input_schema)(), "", &mut names);
            offenders.extend(
                names
                    .into_iter()
                    .filter(|name| reads_like_approval(name))
                    .map(|name| format!("tool {}: argument `{name}`", tool.name)),
            );
        }
        for prompt in prompts::REGISTRY {
            offenders.extend(
                prompt
                    .arguments
                    .iter()
                    .filter(|arg| reads_like_approval(arg.name))
                    .map(|arg| format!("prompt {}: argument `{}`", prompt.name, arg.name)),
            );
        }
        super::assert_none(
            "an argument reads like approval - Rezure asks the user itself, never the AI app",
            offenders,
        );
    }

    #[test]
    fn every_prompt_has_a_level() {
        let off: Vec<&str> = prompts::REGISTRY
            .iter()
            .filter(|prompt| prompt.meta.min_level == Level::Off)
            .map(|prompt| prompt.name)
            .collect();
        assert!(off.is_empty(), "prompts with min_level Off: {off:?}");
    }

    #[test]
    fn approval_words_are_matched_by_part_in_any_case() {
        for name in ["confirm", "force_drop", "skip_approval", "I_am_SURE", "yes"] {
            assert!(reads_like_approval(name), "{name}");
        }
        for name in [
            "project",
            "enforce_ssl",
            "database",
            "php_version",
            "description",
        ] {
            assert!(!reads_like_approval(name), "{name}");
        }
    }

    #[test]
    fn nested_properties_are_named_with_their_path() {
        let schema = serde_json::json!({
            "type": "object",
            "properties": {
                "settings": {
                    "type": "object",
                    "properties": { "force": { "type": "boolean" } }
                },
                "list": { "type": "array", "items": {
                    "type": "object", "properties": { "approve": { "type": "boolean" } }
                } }
            }
        });
        let mut names = Vec::new();
        property_names(&schema, "", &mut names);
        names.sort();
        assert_eq!(
            names,
            ["list", "list.approve", "settings", "settings.force"]
        );
        assert!(names.iter().any(|name| reads_like_approval(name)));
    }
}

// ------------------------------------------------------------------ the scanner itself

mod scanner {
    use super::*;

    #[test]
    fn comments_and_literals_are_blanked_but_lines_kept() {
        let src = "let a = \"x.lock().unwrap()\"; // commands::x\n/* a /* nested */ commands */ b\nlet c = '{'; let d: &'a str = r#\"}\"#;";
        let out = strip(src);
        assert_eq!(out.len(), src.len());
        assert_eq!(out.matches('\n').count(), 2);
        assert!(!out.contains("lock"), "{out}");
        assert!(!out.contains("commands"), "{out}");
        assert!(out.contains("'a str"), "a lifetime stays: {out}");
        assert!(!out.contains('{') && !out.contains('}'), "{out}");
        assert!(
            out.ends_with("b\nlet c = ' '; let d: &'a str = r#\" \"#;"),
            "{out}"
        );
    }

    #[test]
    fn escaped_quotes_and_byte_strings_do_not_end_a_literal_early() {
        let out = strip(r#"let a = "say \"hi\" {"; let b = b"}"; let c = '\''; x"#);
        assert!(!out.contains('{') && !out.contains('}'), "{out}");
        assert!(out.trim_end().ends_with('x'), "{out}");
    }

    #[test]
    fn test_items_are_blanked_and_test_only_files_named() {
        let code = strip(
            "fn keep() { a.lock().unwrap(); }\n\
             #[cfg(test)]\nmod tests {\n    fn t() { b.lock().unwrap(); }\n}\n\
             #[cfg(test)]\npub mod snapshot;\n\
             #[cfg(test)]\nuse std::{fmt, io};\n\
             #[cfg(test)]\n#[allow(dead_code)]\npub(crate) fn helper() -> Foo { Foo { x: 1 } }\n\
             fn after() {}\n",
        );
        let (out, mods) = blank_test_items(&code);
        assert_eq!(mods, vec!["snapshot".to_string()]);
        assert_eq!(find_spaced(&out, ".lock().unwrap()").len(), 1);
        assert!(
            out.contains("fn keep()") && out.contains("fn after()"),
            "{out}"
        );
        assert!(!out.contains("helper") && !out.contains("fmt"), "{out}");
        assert_eq!(out.matches('\n').count(), code.matches('\n').count());
    }

    #[test]
    fn a_lock_split_over_lines_is_still_found() {
        let code = "let x = settings\n    .0\n    .lock()\n    .unwrap()\n    .field;";
        assert_eq!(find_spaced(code, ".lock().unwrap()").len(), 1);
    }

    #[test]
    fn commands_is_matched_as_a_whole_word_only() {
        let code = "use crate::commands::x; let my_commands = 1; commands_list(); super::commands";
        assert_eq!(find_word(code, "commands").len(), 2);
    }

    #[test]
    fn the_handler_list_is_the_only_place_lib_may_name_commands() {
        let code = "mod commands;\nfn run() { b.invoke_handler(tauri::generate_handler![commands::a::b, commands::c::d]); }\nfn other() { commands::x(); }";
        let left = without_registration(code);
        assert_eq!(find_word(&left, "commands").len(), 1);
    }

    #[test]
    fn child_dirs_follow_rusts_module_layout() {
        assert_eq!(child_dir("lib.rs"), "");
        assert_eq!(child_dir("utils/mod.rs"), "utils/");
        assert_eq!(child_dir("services/projects.rs"), "services/projects/");
    }

    fn fake(path: &str, src: &str) -> Source {
        Source {
            path: path.to_string(),
            code: blank_test_items(&strip(src)).0,
        }
    }

    /// The rule names each break by file and line, and lets the words be
    /// in comments, strings and tests.
    #[test]
    fn a_tool_that_does_the_work_itself_is_named_by_line() {
        let source = fake(
            "services/mcp/tools/manage.rs",
            r#"use std::fs;
fn run(call: &Call) {
    let _g = call.ctx.ops.acquire(&["vhosts"], a, "x", m);
    call.ctx.record_activity(change);
    std::process::Command::new("nginx");
    lifecycle::record(ctx, a, d, o, t, &r);
    // fs::write is fine in a comment, and "Command" in a string
}
#[cfg(test)]
mod tests { fn t() { std::fs::read("x"); } }
"#,
        );
        let offenders = tool_door_offenders(&source);
        assert_eq!(
            offenders,
            [
                "services/mcp/tools/manage.rs:1  fs",
                "services/mcp/tools/manage.rs:3  acquire",
                "services/mcp/tools/manage.rs:4  record_activity",
                "services/mcp/tools/manage.rs:5  process",
                "services/mcp/tools/manage.rs:5  Command",
                "services/mcp/tools/manage.rs:6  lifecycle::record(",
            ]
        );
    }

    #[test]
    fn the_tool_rule_covers_the_tools_module_and_its_folder_only() {
        assert!(is_mcp_tool_file("services/mcp/tools.rs"));
        assert!(is_mcp_tool_file("services/mcp/tools/read.rs"));
        assert!(!is_mcp_tool_file("services/mcp/server.rs"));
        assert!(!is_mcp_tool_file("services/mcp/toolsmith.rs"));
    }

    #[test]
    fn the_test_only_utils_are_left_out() {
        let paths: Vec<String> = sources().into_iter().map(|s| s.path).collect();
        assert!(paths.iter().any(|p| p == "services/process.rs"));
        assert!(
            !paths.iter().any(|p| p == "utils/test_http.rs"),
            "{paths:?}"
        );
        assert!(!paths.iter().any(|p| p == "utils/snapshot.rs"), "{paths:?}");
    }
}
