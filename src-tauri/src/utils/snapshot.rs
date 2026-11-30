//! Snapshot assertions for tests: compare output against a file committed
//! under `src-tauri/snapshots/`.
//!
//! Used as the baseline for refactors that must not change behavior (see
//! TahapFND-01 in `docs/v3/rezure-app-v3.8-phases-tasks.md`). A mismatch
//! fails the test and writes the new output next to the snapshot as
//! `<name>.new`, so the two can be diffed. When a change is intended,
//! regenerate with:
//!
//! ```text
//! REZURE_UPDATE_SNAPSHOTS=1 cargo test --lib
//! ```
//!
//! and review the diff before committing it.

use std::fs;
use std::path::PathBuf;

/// Set to `1` to write the current output as the new snapshot.
const UPDATE_ENV: &str = "REZURE_UPDATE_SNAPSHOTS";

fn snapshot_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("snapshots")
}

/// Line endings are normalized so a checkout with `core.autocrlf` doesn't
/// fail every snapshot.
fn normalize(text: &str) -> String {
    let mut text = text.replace("\r\n", "\n");
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text
}

/// Fails unless `actual` matches `snapshots/<name>`.
///
/// A missing snapshot is a failure too, not a silent write: a baseline has
/// to be created on purpose, with [`UPDATE_ENV`] set.
#[track_caller]
pub fn assert_snapshot(name: &str, actual: &str) {
    let path = snapshot_dir().join(name);
    let actual = normalize(actual);

    if std::env::var(UPDATE_ENV).is_ok_and(|v| v == "1") {
        fs::create_dir_all(snapshot_dir()).unwrap();
        fs::write(&path, &actual).unwrap();
        let _ = fs::remove_file(path.with_extension(new_extension(&path)));
        return;
    }

    let expected = match fs::read_to_string(&path) {
        Ok(text) => normalize(&text),
        Err(_) => panic!(
            "snapshot {} doesn't exist yet. Create it with {UPDATE_ENV}=1 and review it before committing.",
            path.display()
        ),
    };

    if expected != actual {
        let new_path = path.with_extension(new_extension(&path));
        let _ = fs::write(&new_path, &actual);
        let first_difference = expected
            .lines()
            .zip(actual.lines())
            .position(|(e, a)| e != a)
            .unwrap_or_else(|| expected.lines().count().min(actual.lines().count()));
        panic!(
            "snapshot {} doesn't match (first difference at line {}). New output written to {}. \
             If the change is intended, rerun with {UPDATE_ENV}=1.",
            path.display(),
            first_difference + 1,
            new_path.display()
        );
    }
}

/// `list_projects.json` → `json.new`, so the `.new` file sits beside the
/// snapshot with the same name.
fn new_extension(path: &std::path::Path) -> String {
    match path.extension().and_then(|e| e.to_str()) {
        Some(ext) => format!("{ext}.new"),
        None => "new".to_string(),
    }
}
