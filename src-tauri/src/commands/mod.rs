//! Tauri command handlers exposed to the frontend via `invoke()`.
//! Kept thin — delegates to `services/` for actual logic.

pub mod binaries;
pub mod changelog;
pub mod composer;
pub mod connections;
pub mod database;
pub mod db_profiles;
pub mod dev_servers;
pub mod donate;
pub mod logs;
pub mod node;
pub mod odoo;
pub mod php;
pub mod postgres;
pub mod projects;
pub mod services;
pub mod settings;
pub mod share;
pub mod stickers;
pub mod support;

use tauri::AppHandle;

use crate::services::activity::Actor;
use crate::services::ctx::Ctx;
use crate::services::progress::Progress;
use crate::utils::error::AppError;

/// A new long operation started from Rezure's window, for a command that
/// reports progress (an install) — see `services::progress`.
pub(crate) fn ui_progress(app: &AppHandle) -> Result<Progress, AppError> {
    Ok(Ctx::from_app(app)?.progress(Actor::Ui))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use crate::utils::snapshot::assert_snapshot;

    /// Every `#[tauri::command]` in `src/commands/`, one per line as
    /// `module::signature`, whitespace collapsed. Read from the source so
    /// the list can't drift from what's actually compiled.
    fn command_signatures() -> Vec<String> {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/commands");
        let mut files: Vec<PathBuf> = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|e| e == "rs"))
            .collect();
        files.sort();

        let mut signatures = Vec::new();
        for file in files {
            let module = file.file_stem().unwrap().to_string_lossy().to_string();
            let source = fs::read_to_string(&file).unwrap();
            let mut lines = source.lines();
            while let Some(line) = lines.next() {
                if !line.trim_start().starts_with("#[tauri::command") {
                    continue;
                }
                // The signature runs from the `fn` line to the body's `{`.
                let mut signature = String::new();
                for next in lines.by_ref() {
                    let next = next.trim();
                    if next.starts_with("#[") || next.starts_with("///") {
                        continue;
                    }
                    signature.push(' ');
                    signature.push_str(next);
                    if next.ends_with('{') {
                        break;
                    }
                }
                let signature = signature
                    .trim()
                    .trim_end_matches('{')
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .replace("( ", "(")
                    .replace(", )", ")");
                signatures.push(format!("{module}::{signature}"));
            }
        }
        signatures
    }

    /// Baseline for v3.8 Fondasi: the refactor moves logic out of commands
    /// but must not drop, rename or re-sign one without the frontend
    /// changing with it (checked again in TahapFND-14).
    #[test]
    fn command_signatures_match_the_baseline() {
        let signatures = command_signatures();
        let mut text = format!("# {} commands\n", signatures.len());
        for signature in &signatures {
            text.push_str(signature);
            text.push('\n');
        }
        assert_snapshot("commands.txt", &text);
    }
}
