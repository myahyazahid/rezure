//! Turning what a caller typed into something that exists: the shared rules
//! every resolver follows.
//!
//! The UI only ever offers valid choices, so commands used to trust what
//! they were sent. A caller without a dropdown (an AI app over MCP in v3.9,
//! a typo in a test) sends free text, and an action that stores it as-is
//! writes nonsense: a pin to a PHP version that isn't there, a project id
//! that names nothing. So each action function resolves its inputs first
//! (TahapFND-06 in `docs/v3/rezure-app-v3.8-phases-tasks.md`), through the
//! resolver next to the thing it names:
//!
//! - `projects::resolve`, `ServiceManager::resolve`, `db_profiles::resolve`,
//!   `connections::resolve`: by id, then by name (and for a project its
//!   domain or folder), ignoring case — see [`by_name`].
//! - `php::resolve_installed` and the same for Node.js, PostgreSQL and
//!   Composer: an exact version, or the one installed version a shorter one
//!   names (`8.3` for 8.3.20) — see [`version`].
//! - [`Runtime`](crate::services::runtime::Runtime): a fixed choice parsed
//!   from text, not a free string.
//!
//! A match returns the thing itself. No match is the thing's own "not
//! found" error, listing what would have matched. More than one is
//! [`AppError::Ambiguous`], listing the candidates, rather than a guess.

use crate::utils::error::AppError;

/// One thing a name can resolve to.
pub struct Choice<T> {
    /// Its id: an exact match on this always wins.
    pub id: String,
    /// Other names it answers to, compared ignoring case and surrounding
    /// spaces: a display name, a domain, a folder.
    pub aliases: Vec<String>,
    /// How it's listed in an error: its id, with its name beside it where
    /// that differs.
    pub label: String,
    pub item: T,
}

impl<T> Choice<T> {
    /// A choice listed as `name (id)`, or just `id` when the two agree.
    pub fn new(id: impl Into<String>, name: impl Into<String>, item: T) -> Self {
        let id = id.into();
        let name = name.into();
        let label = label(&id, &name);
        Self {
            aliases: vec![name],
            id,
            label,
            item,
        }
    }

    /// Adds more names it answers to.
    pub fn also(mut self, alias: impl Into<String>) -> Self {
        self.aliases.push(alias.into());
        self
    }
}

/// How a thing is listed among the choices in an error: `name (id)`, or
/// just `id` when the two agree.
pub fn label(id: &str, name: &str) -> String {
    if name.is_empty() || name == id {
        id.to_string()
    } else {
        format!("{name} ({id})")
    }
}

fn normalize(text: &str) -> String {
    text.trim().to_lowercase()
}

/// Resolves `query` among `choices`: an exact id first, then any id or
/// alias equal to it ignoring case. `what` names the kind of thing for an
/// ambiguity ("project"), and `not_found` builds the thing's own error from
/// the query and the labels of every choice.
pub fn by_name<T>(
    what: &str,
    query: &str,
    choices: Vec<Choice<T>>,
    not_found: impl FnOnce(String, Vec<String>) -> AppError,
) -> Result<T, AppError> {
    let mut choices = choices;
    if let Some(index) = choices.iter().position(|choice| choice.id == query) {
        return Ok(choices.swap_remove(index).item);
    }
    let wanted = normalize(query);
    let (matching, rest): (Vec<Choice<T>>, Vec<Choice<T>>) =
        choices.into_iter().partition(|choice| {
            normalize(&choice.id) == wanted
                || choice
                    .aliases
                    .iter()
                    .any(|alias| !alias.is_empty() && normalize(alias) == wanted)
        });
    pick(what, query, matching, rest, not_found)
}

/// Resolves a version `query` among `choices` (each a version string and
/// its thing): an exact version first, then the versions it's the start of
/// at a dot boundary (`8.3` names 8.3.20, not 8.30.1). A leading `v`
/// (`v20.11.1`, as Node.js prints it) is ignored.
pub fn version<T>(
    what: &str,
    query: &str,
    choices: Vec<(String, T)>,
    not_found: impl FnOnce(String, Vec<String>) -> AppError,
) -> Result<T, AppError> {
    let wanted = query.trim();
    let wanted = wanted
        .strip_prefix(['v', 'V'])
        .filter(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
        .unwrap_or(wanted);
    let mut choices: Vec<Choice<T>> = choices
        .into_iter()
        .map(|(version, item)| Choice {
            id: version.clone(),
            aliases: Vec::new(),
            label: version,
            item,
        })
        .collect();
    if let Some(index) = choices.iter().position(|choice| choice.id == wanted) {
        return Ok(choices.swap_remove(index).item);
    }
    let prefix = format!("{wanted}.");
    let (matching, rest): (Vec<Choice<T>>, Vec<Choice<T>>) = choices
        .into_iter()
        .partition(|choice| !wanted.is_empty() && choice.id.starts_with(&prefix));
    pick(what, query, matching, rest, not_found)
}

/// One match is the answer, several an ambiguity, none the caller's error
/// with every choice listed.
fn pick<T>(
    what: &str,
    query: &str,
    mut matching: Vec<Choice<T>>,
    rest: Vec<Choice<T>>,
    not_found: impl FnOnce(String, Vec<String>) -> AppError,
) -> Result<T, AppError> {
    match matching.len() {
        1 => Ok(matching.remove(0).item),
        0 => Err(not_found(
            query.to_string(),
            rest.into_iter().map(|choice| choice.label).collect(),
        )),
        _ => Err(AppError::Ambiguous {
            what: what.to_string(),
            query: query.to_string(),
            matches: matching.into_iter().map(|choice| choice.label).collect(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn not_found(id: String, available: Vec<String>) -> AppError {
        AppError::ProjectNotFound { id, available }
    }

    fn projects() -> Vec<Choice<&'static str>> {
        vec![
            Choice::new("shop", "shop", "shop").also("shop.test"),
            Choice::new("link-1a2b", "Blog", "blog").also("blog.test"),
            Choice::new("link-3c4d", "blog-old", "blog-old").also("blog.test"),
        ]
    }

    #[test]
    fn an_exact_id_wins_then_a_name_or_alias_ignoring_case() {
        assert_eq!(
            by_name("project", "link-1a2b", projects(), not_found).unwrap(),
            "blog"
        );
        assert_eq!(
            by_name("project", " BLOG ", projects(), not_found).unwrap(),
            "blog"
        );
        assert_eq!(
            by_name("project", "Shop.Test", projects(), not_found).unwrap(),
            "shop"
        );
    }

    #[test]
    fn no_match_lists_every_choice() {
        let err = by_name("project", "tidak-ada", projects(), not_found).unwrap_err();
        match &err {
            AppError::ProjectNotFound { id, available } => {
                assert_eq!(id, "tidak-ada");
                assert_eq!(
                    available,
                    &["shop", "Blog (link-1a2b)", "blog-old (link-3c4d)"]
                );
            }
            other => panic!("expected ProjectNotFound, got {other:?}"),
        }
        assert_eq!(
            err.to_string(),
            "project not found: tidak-ada - choose one of: shop, Blog (link-1a2b), blog-old (link-3c4d)"
        );
    }

    #[test]
    fn two_matches_are_an_ambiguity_not_a_guess() {
        let err = by_name("project", "blog.test", projects(), not_found).unwrap_err();
        match err {
            AppError::Ambiguous { what, matches, .. } => {
                assert_eq!(what, "project");
                assert_eq!(matches, ["Blog (link-1a2b)", "blog-old (link-3c4d)"]);
            }
            other => panic!("expected Ambiguous, got {other:?}"),
        }
    }

    fn versions() -> Vec<(String, &'static str)> {
        ["8.4.1", "8.3.20", "8.3.12", "8.30.1"]
            .into_iter()
            .map(|v| (v.to_string(), v))
            .collect()
    }

    fn version_not_found(version: String, available: Vec<String>) -> AppError {
        AppError::PhpVersionNotFound { version, available }
    }

    #[test]
    fn a_version_matches_exactly_or_as_the_one_it_starts() {
        assert_eq!(
            version("PHP version", "8.3.12", versions(), version_not_found).unwrap(),
            "8.3.12"
        );
        assert_eq!(
            version("PHP version", "8.4", versions(), version_not_found).unwrap(),
            "8.4.1"
        );
        // A dot boundary: "8.3" is not the start of 8.30.1.
        assert_eq!(
            version("PHP version", "8.30", versions(), version_not_found).unwrap(),
            "8.30.1"
        );
        assert_eq!(
            version("PHP version", "v8.4.1", versions(), version_not_found).unwrap(),
            "8.4.1"
        );
    }

    #[test]
    fn a_short_version_naming_several_is_ambiguous() {
        let err = version("PHP version", "8.3", versions(), version_not_found).unwrap_err();
        assert!(
            matches!(&err, AppError::Ambiguous { matches, .. } if matches == &["8.3.20", "8.3.12"]),
            "{err:?}"
        );
        assert_eq!(
            err.to_string(),
            "\"8.3\" matches more than one PHP version: 8.3.20, 8.3.12 - say which one"
        );
    }

    #[test]
    fn a_version_not_installed_lists_the_installed_ones() {
        let err = version("PHP version", "9.9", versions(), version_not_found).unwrap_err();
        assert_eq!(
            err.to_string(),
            "php version not installed: 9.9 - choose one of: 8.4.1, 8.3.20, 8.3.12, 8.30.1"
        );
        // With nothing installed there's nothing to list.
        let none = version(
            "PHP version",
            "8.4",
            Vec::<(String, ())>::new(),
            version_not_found,
        )
        .unwrap_err();
        assert_eq!(none.to_string(), "php version not installed: 8.4");
    }
}
