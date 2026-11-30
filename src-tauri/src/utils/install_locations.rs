//! Finding a program another installer put on the machine, by its
//! well-known install path.
//!
//! Shared by `services::db_clients` (SQL clients) and `services::editors`
//! (code editors). An install path is stable, cheap to check, and easy for a
//! contributor to extend with one more entry. Registry scraping is none of
//! those.
//!
//! A location is a Windows path that may start with one of these, expanded
//! at lookup time, because hard-coding `C:\Program Files` breaks on any
//! machine that redirects it:
//!
//! * `$LOCALAPPDATA\` - the per-user `AppData\Local`
//! * `$PROGRAMFILES\` - `%ProgramFiles%`
//! * `$PROGRAMFILESX86\` - `%ProgramFiles(x86)%`
//!
//! Anything else is taken literally (`C:\laragon\bin\…`). A location may
//! also contain a single `*`, which matches one path segment. That is enough
//! for versioned install folders (`MySQL Workbench 8.0 CE`, `PhpStorm
//! 2024.3`) without pulling in a glob crate.

use std::path::{Path, PathBuf};

/// `location` with its `$VAR` prefix expanded. `None` when the variable
/// isn't set on this machine.
pub fn expand(location: &str) -> Option<PathBuf> {
    let (var, rest) = match location {
        l if l.starts_with("$LOCALAPPDATA\\") => (dirs::data_local_dir()?, &l[14..]),
        l if l.starts_with("$PROGRAMFILESX86\\") => (
            PathBuf::from(std::env::var_os("ProgramFiles(x86)")?),
            &l[17..],
        ),
        l if l.starts_with("$PROGRAMFILES\\") => {
            (PathBuf::from(std::env::var_os("ProgramFiles")?), &l[14..])
        }
        l => (PathBuf::new(), l),
    };
    Some(var.join(rest))
}

/// Resolves a location to a real file, expanding a single `*` segment by
/// listing its parent. When several match, the one that sorts last wins,
/// which for versioned folders is usually the newest: a machine with two
/// Workbench versions gets one of them, not an error.
pub fn resolve(location: &str) -> Option<PathBuf> {
    resolve_path(&expand(location)?)
}

/// [`resolve`] for a path that is already expanded.
fn resolve_path(path: &Path) -> Option<PathBuf> {
    let text = path.to_str()?;

    let Some((before, after)) = text.split_once('*') else {
        return path.is_file().then(|| path.to_path_buf());
    };

    let parent = Path::new(before.trim_end_matches(['\\', '/']));
    let tail = after.trim_start_matches(['\\', '/']);
    let mut matches: Vec<PathBuf> = std::fs::read_dir(parent)
        .ok()?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path().join(tail))
        .filter(|candidate| candidate.is_file())
        .collect();
    matches.sort();
    matches.pop()
}

/// The first of `locations` that resolves to a real file.
pub fn first(locations: &[&str]) -> Option<PathBuf> {
    locations.iter().find_map(|l| resolve(l))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Laragon entries carry no `$VAR` prefix. They must come through
    /// `expand` untouched, not be dropped or re-rooted.
    #[test]
    fn a_literal_location_expands_to_itself() {
        let literal = r"C:\laragon\bin\heidisql\heidisql.exe";
        assert_eq!(expand(literal), Some(PathBuf::from(literal)));
    }

    #[test]
    fn a_location_with_no_wildcard_that_does_not_exist_resolves_to_nothing() {
        assert!(resolve(r"$PROGRAMFILES\DefinitelyNotInstalled9f3a\nope.exe").is_none());
    }

    /// Two versioned folders: the one that sorts last is picked, and a
    /// folder without the file is skipped rather than returned.
    #[test]
    fn a_wildcard_segment_picks_the_last_folder_that_has_the_file() {
        let root =
            std::env::temp_dir().join(format!("rezure-install-locations-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for version in ["App 2023.1", "App 2024.3"] {
            let bin = root.join(version).join("bin");
            std::fs::create_dir_all(&bin).unwrap();
            std::fs::write(bin.join("app.exe"), b"").unwrap();
        }
        std::fs::create_dir_all(root.join("App 2099.9").join("bin")).unwrap();

        let found = resolve_path(&root.join("*").join("bin").join("app.exe"));

        assert_eq!(
            found,
            Some(root.join("App 2024.3").join("bin").join("app.exe"))
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
