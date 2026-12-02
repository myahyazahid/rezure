//! The prompt files checked against the tool registry, and rendering.

use std::collections::HashSet;
use std::sync::Arc;

use serde_json::json;

use super::*;
use crate::db::projects::{ProjectInfo, ProjectKind};
use crate::services::frameworks::ServeProfile;
use crate::services::mcp::{access, tools};
use crate::services::projects::FakeHosting;
use crate::services::ServiceManager;

const LEVELS: [Level; 3] = [Level::ReadOnly, Level::Manage, Level::Full];

/// Every `` `…` `` span in `text`.
fn code_spans(text: &str) -> Vec<&str> {
    text.split('`').skip(1).step_by(2).collect()
}

/// A tool name as the files write it: lowercase words joined by `_`.
fn looks_like_tool(span: &str) -> bool {
    span.contains('_')
        && span
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        && span.starts_with(|c: char| c.is_ascii_lowercase())
}

#[test]
fn prompts_have_unique_names_text_and_a_report() {
    let mut names = HashSet::new();
    for prompt in REGISTRY {
        assert!(names.insert(prompt.name), "{} listed twice", prompt.name);
        assert!(!prompt.description.is_empty(), "{}", prompt.name);
        for level in LEVELS {
            if !access::prompt_visible(&prompt.meta, level) {
                continue;
            }
            let text = for_level(prompt.text, level).unwrap();
            assert!(text.contains("## Report"), "{}: no report", prompt.name);
            for part in ["**Found**", "**Done**", "**For the user**"] {
                assert!(text.contains(part), "{}: report lacks {part}", prompt.name);
            }
        }
    }
}

/// What the TahapMCP-11 table lists, at its levels.
#[test]
fn every_prompt_in_the_table_is_there_at_its_level() {
    let table = [
        ("troubleshoot", Level::ReadOnly),
        ("diagnose-project", Level::ReadOnly),
        ("health-check", Level::ReadOnly),
        ("explain-setup", Level::ReadOnly),
        ("configure-env", Level::ReadOnly),
        ("fix-port-conflict", Level::Manage),
        ("match-php-version", Level::Manage),
        ("new-project", Level::Manage),
        ("adopt-database", Level::Manage),
        ("migrate-from-laragon", Level::Manage),
        ("share-project", Level::Manage),
        ("backup-database", Level::Full),
        ("reset-database", Level::Manage),
    ];
    assert_eq!(REGISTRY.len(), table.len());
    for (name, level) in table {
        let prompt = find(name).unwrap_or_else(|| panic!("no prompt {name}"));
        assert_eq!(prompt.meta.min_level, level, "{name}");
    }
}

/// The check the files are written for: at every level a prompt is shown
/// at, each tool it names exists and can be called there, and each prompt
/// it points to is shown there too. Read from the Markdown itself.
#[test]
fn a_prompt_names_only_tools_and_prompts_of_its_level() {
    for prompt in REGISTRY {
        for level in LEVELS {
            if !access::prompt_visible(&prompt.meta, level) {
                continue;
            }
            let text = for_level(prompt.text, level).unwrap();
            for span in code_spans(&text) {
                if let Some(other) = span.strip_prefix('/') {
                    let other = find(other).unwrap_or_else(|| {
                        panic!(
                            "{} points to a prompt that isn't there: {span}",
                            prompt.name
                        )
                    });
                    assert!(
                        access::prompt_visible(&other.meta, level),
                        "{} at {level:?} points to {span}, which needs {:?}",
                        prompt.name,
                        other.meta.min_level
                    );
                } else if looks_like_tool(span) {
                    let tool = tools::find(span).unwrap_or_else(|| {
                        panic!("{} names a tool that isn't there: {span}", prompt.name)
                    });
                    assert!(
                        tool.meta.min_level <= level,
                        "{} at {level:?} names {span}, which needs {:?}",
                        prompt.name,
                        tool.meta.min_level
                    );
                }
            }
        }
    }
}

/// The check catches a tool above the level, and one that doesn't exist.
#[test]
fn the_tool_check_would_catch_a_wrong_name() {
    assert!(looks_like_tool("drop_database"));
    assert!(looks_like_tool("get_status"));
    assert!(!looks_like_tool("DB_HOST"));
    assert!(!looks_like_tool(".env"));
    assert!(!looks_like_tool("php.ini"));
    assert!(!looks_like_tool("rezure://guide"));
    assert!(tools::find("drop_everything").is_none());
}

#[test]
fn level_blocks_show_only_where_they_apply() {
    let reset = find("reset-database").unwrap();
    let manage = for_level(reset.text, Level::Manage).unwrap();
    let full = for_level(reset.text, Level::Full).unwrap();
    assert!(!manage.contains("export_database"), "{manage}");
    assert!(manage.contains("can't be made from here"), "{manage}");
    assert!(full.contains("export_database"), "{full}");
    assert!(!full.contains("can't be made from here"), "{full}");
    assert!(!full.contains("<!--"), "{full}");

    // Inline, mid-sentence.
    let port = find("fix-port-conflict").unwrap();
    let manage = for_level(port.text, Level::Manage).unwrap();
    assert!(!manage.contains("update_settings"), "{manage}");
    assert!(
        manage.contains("move Rezure's side instead, or tell them"),
        "{manage}"
    );
    let full = for_level(port.text, Level::Full).unwrap();
    assert!(
        full.contains("instead (`update_settings` with `defaultPort`), or"),
        "{full}"
    );

    let troubleshoot = find("troubleshoot").unwrap();
    let read_only = for_level(troubleshoot.text, Level::ReadOnly).unwrap();
    assert!(read_only.contains("Read-only here"), "{read_only}");
    assert!(!read_only.contains("restart_service"), "{read_only}");
}

#[test]
fn a_bad_marker_is_refused() {
    assert!(for_level("a\n<!-- if root -->\nb\n<!-- end -->", Level::Full).is_err());
    assert!(for_level("a\n<!-- if manage -->\nb", Level::Full).is_err());
    assert!(for_level("a\n<!-- end -->", Level::Full).is_err());
    assert!(for_level("a <!-- if manage --> b", Level::Full).is_err());
}

#[test]
fn rendering_says_what_was_given_and_what_wasnt() {
    let troubleshoot = find("troubleshoot").unwrap();
    let args = json!({ "symptom": "the site\nshows   502" });
    let text = render(troubleshoot, Level::Manage, args.as_object().unwrap()).unwrap();
    assert!(
        text.starts_with("# Rezure: Troubleshoot Rezure\n"),
        "{text}"
    );
    assert!(text.contains("- symptom: the site shows 502\n"), "{text}");
    assert!(text.contains("access level is Auto (safe)"), "{text}");

    let diagnose = find("diagnose-project").unwrap();
    let text = render(diagnose, Level::ReadOnly, &Map::new()).unwrap();
    assert!(
        text.contains("- project: not given - leave it out"),
        "{text}"
    );

    let backup = find("backup-database").unwrap();
    let err = render(backup, Level::Full, &Map::new())
        .unwrap_err()
        .to_string();
    assert!(err.contains("database"), "{err}");
}

fn project(id: &str) -> ProjectInfo {
    ProjectInfo {
        id: id.to_string(),
        name: id.to_string(),
        path: format!(r"C:\Rezure\www\{id}"),
        domain: format!("{id}.test"),
        stack: "PHP".to_string(),
        framework: "php".to_string(),
        detected_framework: "php".to_string(),
        framework_overridden: false,
        docroot: format!(r"C:\Rezure\www\{id}"),
        serve: ServeProfile::Php,
        dev_port: None,
        has_hosts_entry: false,
        last_opened_at: None,
        open_count: 0,
        kind: ProjectKind::Scanned,
        missing: false,
        domain_invalid: false,
        php_version: None,
        node_version: None,
        stack_info: None,
    }
}

#[test]
fn project_completion_offers_the_projects_there_are() {
    let (ctx, _) = Ctx::for_test(ServiceManager::new(Vec::new()));
    let ctx = ctx.with_hosting(Arc::new(FakeHosting::with(vec![
        project("shop"),
        project("shop-api"),
        project("blog"),
    ])));

    assert_eq!(
        complete(&ctx, Completes::Project, ""),
        ["blog", "shop", "shop-api"]
    );
    assert_eq!(
        complete(&ctx, Completes::Project, "SH"),
        ["shop", "shop-api"]
    );
    assert!(complete(&ctx, Completes::Project, "zz").is_empty());
}

#[test]
fn port_and_framework_completions() {
    let (ctx, _) = Ctx::for_test(ServiceManager::new(Vec::new()));
    assert_eq!(
        complete(&ctx, Completes::Port, ""),
        ["80", "443", "3306", "5432"]
    );
    assert_eq!(complete(&ctx, Completes::Port, "4"), ["443"]);
    assert!(complete(&ctx, Completes::Framework, "lar").contains(&"laravel".to_string()));
}
