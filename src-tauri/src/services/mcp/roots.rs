//! Which project the AI app is working in, from its *roots*: the workspace
//! folders an app like Claude Code or VS Code sends when asked
//! (TahapMCP-08).
//!
//! A tool that takes a `project` lets the AI app leave it out when the
//! roots settle it: a root that is a project's folder, or inside one, names
//! that project; failing that, a root that holds exactly one project names
//! it. Linked projects (outside Rezure's `www`) count like any other — the
//! comparison is on the folders, spelled the way `projects::resolve` spells
//! them. No match, or more than one, is never a guess: the tool answers
//! with the choices.
//!
//! Roots are a bonus (TahapMCP-01): only clients that opened with
//! `initialize` and said they have roots are asked, and MCP 2026-07-28
//! deprecates them. Without roots, `project` is simply required.

use crate::db::projects::ProjectInfo;
use crate::services::resolve;
use crate::utils::error::AppError;

/// A workspace folder from a `file://` root URI, spelled like a Windows
/// path. `None` for a URI that isn't a local folder.
pub fn folder_of(uri: &str) -> Option<String> {
    let url = url::Url::parse(uri).ok()?;
    if url.scheme() != "file" {
        return None;
    }
    let path = url.to_file_path().ok()?;
    Some(path.display().to_string())
}

/// One spelling of a folder, for comparing: backslashes, no trailing
/// separator, lower case (Windows paths ignore case).
fn normalized(path: &str) -> String {
    path.trim()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase()
}

/// Whether `inner` is `outer` or a folder somewhere inside it.
fn within(inner: &str, outer: &str) -> bool {
    inner == outer
        || inner
            .strip_prefix(outer)
            .is_some_and(|rest| rest.starts_with('\\'))
}

/// The project the workspace `folders` point at, among `projects`.
///
/// For each folder: the project it's in (the deepest, if projects nest),
/// else the one project inside it. The folders together must agree on one
/// project. Anything else — no folders, none matching, several — is an
/// error for the AI app, listing what it can pass as `project`.
pub fn pick<'a>(
    projects: &'a [ProjectInfo],
    folders: &[String],
) -> Result<&'a ProjectInfo, AppError> {
    let mut found: Vec<&ProjectInfo> = Vec::new();
    for folder in folders {
        let folder = normalized(folder);
        let containing = projects
            .iter()
            .filter(|project| within(&folder, &normalized(&project.path)))
            .max_by_key(|project| project.path.len());
        let matched: Vec<&ProjectInfo> = match containing {
            Some(project) => vec![project],
            None => projects
                .iter()
                .filter(|project| within(&normalized(&project.path), &folder))
                .collect(),
        };
        for project in matched {
            if !found.iter().any(|seen| seen.id == project.id) {
                found.push(project);
            }
        }
    }
    match found.as_slice() {
        [one] => Ok(one),
        [] => Err(needs_project(
            projects,
            if folders.is_empty() {
                "this AI app didn't say which folder it's working in".to_string()
            } else {
                format!(
                    "the workspace ({}) isn't any Rezure project's folder",
                    folders.join(", ")
                )
            },
        )),
        several => Err(needs_project(
            several,
            format!(
                "the workspace ({}) holds several projects",
                folders.join(", ")
            ),
        )),
    }
}

/// `project` is needed, and why it couldn't be worked out; `choices` are
/// what may be passed.
fn needs_project<P: std::borrow::Borrow<ProjectInfo>>(choices: &[P], why: String) -> AppError {
    let labels: Vec<String> = choices
        .iter()
        .map(|project| {
            let project = project.borrow();
            resolve::label(&project.id, &project.name)
        })
        .collect();
    AppError::InvalidArgument {
        name: "project".to_string(),
        reason: format!(
            "say which project - {why}. Pass one of: {}",
            if labels.is_empty() {
                "(Rezure has no projects yet)".to_string()
            } else {
                labels.join(", ")
            }
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::projects::ProjectKind;
    use crate::services::frameworks::ServeProfile;

    fn project(id: &str, path: &str, kind: ProjectKind) -> ProjectInfo {
        ProjectInfo {
            id: id.to_string(),
            name: id.to_string(),
            path: path.to_string(),
            domain: format!("{id}.test"),
            stack: "PHP".to_string(),
            framework: "php".to_string(),
            detected_framework: "php".to_string(),
            framework_overridden: false,
            docroot: path.to_string(),
            serve: ServeProfile::Php,
            dev_port: None,
            has_hosts_entry: false,
            last_opened_at: None,
            open_count: 0,
            kind,
            missing: false,
            domain_invalid: false,
            php_version: None,
            node_version: None,
            stack_info: None,
        }
    }

    fn projects() -> Vec<ProjectInfo> {
        vec![
            project("shop", r"C:\Rezure\www\shop", ProjectKind::Scanned),
            project("shop-api", r"C:\Rezure\www\shop-api", ProjectKind::Scanned),
            project("blog", r"C:\Rezure\www\blog", ProjectKind::Scanned),
            project("client", r"D:\work\client-site", ProjectKind::Linked),
        ]
    }

    fn picked(folders: &[&str]) -> Result<String, AppError> {
        let projects = projects();
        let folders: Vec<String> = folders.iter().map(|f| f.to_string()).collect();
        pick(&projects, &folders).map(|project| project.id.clone())
    }

    #[test]
    fn a_root_that_is_a_project_or_inside_one_names_it() {
        assert_eq!(picked(&[r"C:\Rezure\www\shop"]).unwrap(), "shop");
        // Case, slashes and a trailing separator don't matter.
        assert_eq!(picked(&["c:/rezure/WWW/shop/"]).unwrap(), "shop");
        assert_eq!(picked(&[r"C:\Rezure\www\shop\app\Http"]).unwrap(), "shop");
        // A sibling whose name starts the same is not inside it.
        assert_eq!(picked(&[r"C:\Rezure\www\shop-api"]).unwrap(), "shop-api");
    }

    #[test]
    fn a_linked_project_outside_www_matches_too() {
        assert_eq!(picked(&[r"D:\work\client-site\src"]).unwrap(), "client");
    }

    #[test]
    fn a_root_holding_one_project_names_it() {
        assert_eq!(picked(&[r"D:\work"]).unwrap(), "client");
    }

    #[test]
    fn no_match_lists_every_project() {
        let err = picked(&[r"E:\elsewhere"]).unwrap_err().to_string();
        assert!(err.contains("isn't any Rezure project's folder"), "{err}");
        assert!(err.contains("shop") && err.contains("client"), "{err}");

        let err = picked(&[]).unwrap_err().to_string();
        assert!(err.contains("didn't say which folder"), "{err}");
    }

    #[test]
    fn several_matches_list_only_those() {
        let err = picked(&[r"C:\Rezure\www"]).unwrap_err().to_string();
        assert!(err.contains("holds several projects"), "{err}");
        assert!(err.contains("blog"), "{err}");
        assert!(!err.contains("client"), "{err}");

        // Two roots naming two projects is just as ambiguous.
        assert!(picked(&[r"C:\Rezure\www\shop", r"C:\Rezure\www\blog"]).is_err());
        // Two roots inside one project agree.
        assert_eq!(
            picked(&[r"C:\Rezure\www\shop\app", r"C:\Rezure\www\shop\tests"]).unwrap(),
            "shop"
        );
    }

    #[test]
    fn root_uris_become_folders() {
        assert_eq!(
            folder_of("file:///C:/Rezure/www/shop").as_deref(),
            Some(r"C:\Rezure\www\shop")
        );
        assert_eq!(
            folder_of("file:///D:/my%20work/site").as_deref(),
            Some(r"D:\my work\site")
        );
        assert_eq!(folder_of("https://example.com/x"), None);
        assert_eq!(folder_of("not a uri"), None);
    }
}
