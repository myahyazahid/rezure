//! How much a project's folder holds: what deleting it would take away.
//! A read function for the MCP approval of `delete_project` (TahapMCP-10).

use std::path::Path;

use serde::Serialize;

use crate::services::ctx::Ctx;
use crate::utils::error::AppError;

/// How many entries are counted before giving up: a folder with a huge
/// `node_modules` or `vendor` reads as "at least" this much, quickly,
/// rather than being walked to the end.
pub const MAX_ENTRIES: u64 = 200_000;

/// A project folder's size, as far as it was counted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Footprint {
    pub id: String,
    pub path: String,
    pub bytes: u64,
    pub files: u64,
    /// Whether it holds a Git repository (`.git`), so history goes too
    /// unless it's pushed somewhere.
    pub git: bool,
    /// Counting stopped at [`MAX_ENTRIES`]: the numbers are a floor.
    pub partial: bool,
}

impl Footprint {
    /// "312 MB in 4,120 files (with Git history)".
    pub fn describe(&self) -> String {
        format!(
            "{}{} in {} files{}",
            if self.partial { "at least " } else { "" },
            human_bytes(self.bytes),
            self.files,
            if self.git {
                ", including its Git history (.git)"
            } else {
                ""
            }
        )
    }
}

/// The footprint of the project `query` names. Reads only. Links and
/// junctions inside aren't followed (deleting the folder doesn't delete
/// what they point at).
pub fn footprint(ctx: &Ctx, query: &str) -> Result<Footprint, AppError> {
    let project = super::resolve(ctx, query)?;
    let root = Path::new(&project.path);
    let (bytes, files, partial) = measure(root);
    Ok(Footprint {
        id: project.id,
        path: project.path.clone(),
        bytes,
        files,
        git: root.join(".git").exists(),
        partial,
    })
}

/// Bytes and files under `root`, and whether counting stopped early.
/// Unreadable entries are skipped.
fn measure(root: &Path) -> (u64, u64, bool) {
    let mut bytes = 0u64;
    let mut files = 0u64;
    let mut seen = 0u64;
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            seen += 1;
            if seen > MAX_ENTRIES {
                return (bytes, files, true);
            }
            // `symlink_metadata`: a link (or junction) counts as itself,
            // never as what it points at.
            let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if meta.file_type().is_symlink() || is_junction(&meta) {
                continue;
            }
            if meta.is_dir() {
                pending.push(entry.path());
            } else {
                files += 1;
                bytes += meta.len();
            }
        }
    }
    (bytes, files, false)
}

#[cfg(windows)]
fn is_junction(meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_junction(_meta: &std::fs::Metadata) -> bool {
    false
}

/// "1.2 GB", "312 MB", "18 KB", "900 bytes".
pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [(&str, u64); 3] = [
        ("GB", 1024 * 1024 * 1024),
        ("MB", 1024 * 1024),
        ("KB", 1024),
    ];
    for (unit, size) in UNITS {
        if bytes >= size {
            let value = bytes as f64 / size as f64;
            return if value < 10.0 {
                format!("{value:.1} {unit}")
            } else {
                format!("{value:.0} {unit}")
            };
        }
    }
    format!("{bytes} bytes")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_is_counted_with_its_git_history() {
        let dir = std::env::temp_dir().join(format!("rezure-footprint-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        std::fs::write(dir.join("index.php"), vec![b'a'; 1000]).unwrap();
        std::fs::write(dir.join("src").join("app.php"), vec![b'b'; 24]).unwrap();
        std::fs::write(dir.join(".git").join("HEAD"), b"ref").unwrap();

        let (bytes, files, partial) = measure(&dir);

        assert_eq!((bytes, files, partial), (1027, 3, false));
        let footprint = Footprint {
            id: "shop".into(),
            path: dir.display().to_string(),
            bytes,
            files,
            git: dir.join(".git").exists(),
            partial,
        };
        assert_eq!(
            footprint.describe(),
            "1.0 KB in 3 files, including its Git history (.git)"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sizes_read_in_human_units() {
        assert_eq!(human_bytes(900), "900 bytes");
        assert_eq!(human_bytes(18 * 1024), "18 KB");
        assert_eq!(human_bytes(124 * 1024 * 1024), "124 MB");
        assert_eq!(human_bytes(1536 * 1024 * 1024), "1.5 GB");
    }
}
