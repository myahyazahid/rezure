//! Opens a project folder in the user's code editor: VS Code by default,
//! or whichever one Settings names ([`CodeEditor`]).
//!
//! Like `services::db_clients`, an editor is found by its well-known install
//! path (`utils::install_locations`), not by asking the registry. On top of
//! that, the launcher script its installer puts on `PATH` (`code.cmd`,
//! `cursor.cmd`) is followed back to the editor's own `.exe`, so an editor
//! installed somewhere unusual is still found as long as its command works
//! in a terminal.
//!
//! # Why the `.exe`, never the `.cmd`
//!
//! `code.cmd` would need `cmd.exe` to run it, and `cmd.exe` re-parses its
//! command line: a project folder with `&` or `^` in its name could then turn
//! into a second command. The editor's own `.exe` takes the folder as one
//! argv entry, with no shell in between. Every editor listed here opens a
//! folder given as its first argument, in a new window or the one that
//! already has it.
//!
//! # No per-project `PATH`
//!
//! Unlike `launcher::open_terminal`, the editor doesn't get the project's
//! pinned PHP/Node.js first on its `PATH`. Every editor here is single
//! instance: when one is already open, the process spawned here only hands
//! the folder to it and exits, and the new window (with its integrated
//! terminal) inherits the environment of the instance that was already
//! running. That is the same reason `open_terminal` avoids `wt.exe` for an
//! override, and here there is no fallback that avoids it.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Serialize;

use crate::config::settings::CodeEditor;
use crate::utils::command::HiddenWindow;
use crate::utils::error::AppError;
use crate::utils::{exe_icon, install_locations};

/// One editor in the Settings list, as the frontend shows it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EditorInfo {
    pub id: CodeEditor,
    pub name: &'static str,
    /// Whether it was found on this machine. One that wasn't can still be
    /// chosen: the user may be about to install it.
    pub installed: bool,
    /// The editor's own icon, read out of its `.exe` (`utils::exe_icon`), as
    /// a `data:` URL. `None` when it isn't installed, or its `.exe` has no
    /// icon: the frontend draws a generic code glyph instead.
    pub icon: Option<String>,
}

/// A launcher script an installer puts on `PATH`, and where the editor's
/// own `.exe` sits relative to the folder holding it.
struct Shim {
    script: &'static str,
    /// Folders up from the script's folder.
    up: usize,
    exe: &'static str,
}

/// Where an editor might be installed, and what it's called.
struct Editor {
    id: CodeEditor,
    name: &'static str,
    /// In `utils::install_locations`'s format, checked in order: per-user
    /// installs first, since that's every installer's default.
    locations: &'static [&'static str],
    shims: &'static [Shim],
}

const EDITORS: &[Editor] = &[
    Editor {
        id: CodeEditor::Vscode,
        name: "VS Code",
        locations: &[
            r"$LOCALAPPDATA\Programs\Microsoft VS Code\Code.exe",
            r"$PROGRAMFILES\Microsoft VS Code\Code.exe",
        ],
        // `<install>\bin\code.cmd`.
        shims: &[Shim {
            script: "code.cmd",
            up: 1,
            exe: "Code.exe",
        }],
    },
    Editor {
        id: CodeEditor::Cursor,
        name: "Cursor",
        locations: &[
            r"$LOCALAPPDATA\Programs\cursor\Cursor.exe",
            r"$PROGRAMFILES\Cursor\Cursor.exe",
        ],
        // `<install>\resources\app\bin\cursor.cmd`.
        shims: &[Shim {
            script: "cursor.cmd",
            up: 3,
            exe: "Cursor.exe",
        }],
    },
    Editor {
        id: CodeEditor::Windsurf,
        name: "Windsurf",
        locations: &[
            r"$LOCALAPPDATA\Programs\Windsurf\Windsurf.exe",
            r"$PROGRAMFILES\Windsurf\Windsurf.exe",
        ],
        // `<install>\bin\windsurf.cmd`.
        shims: &[Shim {
            script: "windsurf.cmd",
            up: 1,
            exe: "Windsurf.exe",
        }],
    },
    Editor {
        id: CodeEditor::Zed,
        name: "Zed",
        locations: &[
            r"$LOCALAPPDATA\Programs\Zed\Zed.exe",
            r"$PROGRAMFILES\Zed\Zed.exe",
        ],
        // `<install>\bin\zed.exe`, the command-line helper.
        shims: &[Shim {
            script: "zed.exe",
            up: 1,
            exe: "Zed.exe",
        }],
    },
    Editor {
        id: CodeEditor::Sublime,
        name: "Sublime Text",
        // `subl.exe`, not `sublime_text.exe`: it hands the folder to the
        // window that's already open instead of starting a second copy.
        locations: &[
            r"$PROGRAMFILES\Sublime Text\subl.exe",
            r"$PROGRAMFILES\Sublime Text 3\subl.exe",
        ],
        shims: &[Shim {
            script: "subl.exe",
            up: 0,
            exe: "subl.exe",
        }],
    },
    Editor {
        id: CodeEditor::PhpStorm,
        name: "PhpStorm",
        locations: &[
            // Toolbox 2.x installs here.
            r"$LOCALAPPDATA\Programs\PhpStorm\bin\phpstorm64.exe",
            // The standalone installer: one folder per version.
            r"$PROGRAMFILES\JetBrains\PhpStorm *\bin\phpstorm64.exe",
            // Toolbox 1.x.
            r"$LOCALAPPDATA\JetBrains\Toolbox\apps\PhpStorm\ch-0\*\bin\phpstorm64.exe",
        ],
        shims: &[Shim {
            script: "phpstorm64.exe",
            up: 0,
            exe: "phpstorm64.exe",
        }],
    },
];

fn editor(id: CodeEditor) -> &'static Editor {
    EDITORS
        .iter()
        .find(|editor| editor.id == id)
        // Every `CodeEditor` has an entry (see the test
        // `every_editor_is_listed_once`), so this is the VS Code fallback
        // in name only.
        .unwrap_or(&EDITORS[0])
}

/// The editor's display name, for messages.
pub fn name(id: CodeEditor) -> &'static str {
    editor(id).name
}

/// Where `id`'s editor is installed, when it is — for another list that
/// shows the same app (the MCP page reads its icon).
pub fn exe(id: CodeEditor) -> Option<PathBuf> {
    locate(editor(id))
}

/// The folders on this process's `PATH`.
fn path_dirs() -> Vec<PathBuf> {
    std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect())
        .unwrap_or_default()
}

/// The editor's `.exe` behind the first of its launcher scripts found in
/// `dirs`.
fn through_shims(editor: &Editor, dirs: &[PathBuf]) -> Option<PathBuf> {
    dirs.iter().find_map(|dir| {
        editor.shims.iter().find_map(|shim| {
            if !dir.join(shim.script).is_file() {
                return None;
            }
            let mut root = dir.clone();
            for _ in 0..shim.up {
                root = root.parent()?.to_path_buf();
            }
            let exe = root.join(shim.exe);
            exe.is_file().then_some(exe)
        })
    })
}

fn locate_in(editor: &Editor, dirs: &[PathBuf]) -> Option<PathBuf> {
    install_locations::first(editor.locations).or_else(|| through_shims(editor, dirs))
}

fn locate(editor: &Editor) -> Option<PathBuf> {
    locate_in(editor, &path_dirs())
}

/// Every editor Rezure can open a project in, in the order Settings shows
/// them, each with whether it's installed here and its icon.
pub fn detect() -> Vec<EditorInfo> {
    let dirs = path_dirs();
    EDITORS
        .iter()
        .map(|editor| {
            let exe = locate_in(editor, &dirs);
            EditorInfo {
                id: editor.id,
                name: editor.name,
                installed: exe.is_some(),
                icon: exe.as_deref().and_then(exe_icon::data_url),
            }
        })
        .collect()
}

/// Opens `dir` in `id`'s editor.
///
/// An editor that isn't installed is an error naming the ones that are, so
/// the user knows what to pick in Settings instead.
pub fn open(id: CodeEditor, dir: &Path) -> Result<(), AppError> {
    let editor = editor(id);
    let Some(exe) = locate(editor) else {
        return Err(AppError::EditorNotFound {
            editor: editor.name.to_string(),
            installed: EDITORS
                .iter()
                .filter(|other| other.id != id && locate(other).is_some())
                .map(|other| other.name.to_string())
                .collect(),
        });
    };

    let mut command = Command::new(&exe);
    command.arg(dir);
    // Started from its own folder, the way a Start-menu shortcut starts it,
    // not from Rezure's (see `db_clients::client_command`).
    if let Some(folder) = exe.parent() {
        command.current_dir(folder);
    }
    // `subl.exe` is a console program: without this a black window would
    // flash while it hands the folder over. The other editors are GUI
    // programs, for which Windows ignores the flag.
    command.hidden();

    command
        .spawn()
        .map(|_| ())
        .map_err(|e| AppError::OpenFailed {
            target: editor.name.to_string(),
            reason: e.to_string(),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_editor_is_listed_once() {
        for id in CodeEditor::ALL {
            let entries = EDITORS.iter().filter(|editor| editor.id == id).count();
            assert_eq!(entries, 1, "{id:?}");
        }
        assert_eq!(EDITORS.len(), CodeEditor::ALL.len());
        assert_eq!(EDITORS[0].id, CodeEditor::default());
    }

    /// Every location is something `install_locations` can expand, and
    /// names an `.exe`: a `.cmd` would need a shell (see the module doc).
    #[test]
    fn every_location_and_shim_points_at_an_exe() {
        for editor in EDITORS {
            assert!(!editor.locations.is_empty(), "{}", editor.name);
            for location in editor.locations {
                assert!(location.ends_with(".exe"), "{location}");
                assert!(location.matches('*').count() <= 1, "{location}");
            }
            for shim in editor.shims {
                assert!(shim.exe.ends_with(".exe"), "{}", shim.exe);
            }
        }
    }

    fn temp_root(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("rezure-editors-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        root
    }

    fn touch(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"").unwrap();
    }

    /// A Cursor installed somewhere unusual, with only its command on
    /// `PATH`: the script is followed three folders up to `Cursor.exe`.
    #[test]
    fn a_launcher_script_on_path_leads_back_to_the_editors_exe() {
        let root = temp_root("shim");
        let install = root.join("Tools").join("cursor");
        let bin = install.join("resources").join("app").join("bin");
        touch(&bin.join("cursor.cmd"));
        touch(&install.join("Cursor.exe"));
        let unrelated = root.join("elsewhere");
        std::fs::create_dir_all(&unrelated).unwrap();

        let cursor = editor(CodeEditor::Cursor);
        assert_eq!(
            through_shims(cursor, &[unrelated, bin]),
            Some(install.join("Cursor.exe"))
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A script whose `.exe` isn't where it should be (a broken or
    /// half-removed install) finds nothing rather than a wrong path.
    #[test]
    fn a_launcher_script_without_its_exe_finds_nothing() {
        let root = temp_root("orphan-shim");
        let bin = root.join("Microsoft VS Code").join("bin");
        touch(&bin.join("code.cmd"));

        assert_eq!(through_shims(editor(CodeEditor::Vscode), &[bin]), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A program found on `PATH` under its own name (`subl.exe`) is used
    /// as is.
    #[test]
    fn an_exe_on_path_is_used_directly() {
        let root = temp_root("direct");
        let sublime = root.join("Sublime");
        touch(&sublime.join("subl.exe"));

        assert_eq!(
            through_shims(editor(CodeEditor::Sublime), std::slice::from_ref(&sublime)),
            Some(sublime.join("subl.exe"))
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Prints what's installed on this machine. Run with:
    /// `cargo test --lib services::editors::tests::print_detected -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn print_detected() {
        for editor in EDITORS {
            println!("{} | {:?}", editor.name, locate(editor));
        }
    }
}
