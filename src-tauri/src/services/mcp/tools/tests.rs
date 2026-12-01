//! The tools called directly, as the server would, on a test context.

use std::collections::HashSet;
use std::sync::Arc;

use serde_json::json;

use super::*;
use crate::db::projects::ProjectKind;
use crate::services::frameworks::ServeProfile;
use crate::services::logs::LogStream;
use crate::services::mcp::access::Level;
use crate::services::mcp::tools::read::{DEFAULT_LOG_LINES, MAX_LOG_LINES};
use crate::services::projects::FakeHosting;
use crate::services::ServiceManager;

fn project(id: &str, path: &str) -> ProjectInfo {
    ProjectInfo {
        id: id.to_string(),
        name: id.to_string(),
        path: path.to_string(),
        domain: format!("{id}.test"),
        stack: "Laravel".to_string(),
        framework: "laravel".to_string(),
        detected_framework: "laravel".to_string(),
        framework_overridden: false,
        docroot: format!(r"{path}\public"),
        serve: ServeProfile::Php,
        dev_port: None,
        has_hosts_entry: true,
        last_opened_at: Some(1),
        open_count: 3,
        kind: ProjectKind::Scanned,
        missing: false,
        domain_invalid: false,
        php_version: Some("8.3.20".to_string()),
        node_version: None,
        stack_info: None,
    }
}

struct Rig {
    ctx: Ctx,
    hosting: Arc<FakeHosting>,
    jobs: Jobs,
}

fn rig() -> Rig {
    let hosting = Arc::new(FakeHosting::with(vec![
        project("shop", r"C:\Rezure\www\shop"),
        project("blog", r"C:\Rezure\www\blog"),
    ]));
    let (ctx, _) = Ctx::for_test(ServiceManager::new(Vec::new()));
    Rig {
        ctx: ctx.with_hosting(hosting.clone()),
        hosting,
        jobs: Jobs::new(),
    }
}

impl Rig {
    fn call(&self, name: &str, args: Value) -> Result<Value, AppError> {
        self.call_in(name, args, &[])
    }

    fn call_in(&self, name: &str, args: Value, roots: &[&str]) -> Result<Value, AppError> {
        let Value::Object(args) = args else {
            panic!("arguments must be an object");
        };
        let roots: Vec<String> = roots.iter().map(|root| root.to_string()).collect();
        let tool = find(name).unwrap_or_else(|| panic!("no tool {name}"));
        (tool.run)(&Call {
            ctx: &self.ctx,
            actor: Actor::Mcp {
                client: "Claude Code".to_string(),
            },
            args: &args,
            session: "s-1",
            jobs: &self.jobs,
            roots: &roots,
        })
    }
}

#[test]
fn every_tool_has_a_unique_name_a_description_and_an_object_schema() {
    let mut names = HashSet::new();
    for tool in REGISTRY {
        assert!(names.insert(tool.name), "{} listed twice", tool.name);
        assert!(!tool.description.is_empty(), "{}", tool.name);
        assert_eq!((tool.input_schema)()["type"], "object", "{}", tool.name);
    }
}

/// The tests in `server` take the job tools by their place in the table.
#[test]
fn the_job_tools_keep_their_places() {
    let names: Vec<&str> = REGISTRY[..4].iter().map(|tool| tool.name).collect();
    assert_eq!(
        names,
        ["storage_paths", "get_job", "list_jobs", "cancel_job"]
    );
}

/// Every TahapMCP-08 tool: listed from Read-only, marked read-only, never
/// destructive, never needing approval.
#[test]
fn every_level_1_tool_is_read_only() {
    let level_1 = [
        "get_status",
        "list_projects",
        "diagnose_project",
        "run_doctor",
        "list_php_versions",
        "list_available_versions",
        "list_db_profiles",
        "inspect_db_dir",
        "database_info",
        "localdb_health",
        "port_holder",
        "list_db_connections",
        "list_project_templates",
        "read_log",
        "get_job",
        "list_jobs",
        "storage_paths",
    ];
    for name in level_1 {
        let tool = find(name).unwrap_or_else(|| panic!("no tool {name}"));
        assert_eq!(tool.meta.min_level, Level::ReadOnly, "{name}");
        assert!(tool.meta.annotations.read_only, "{name}");
        assert!(!tool.meta.annotations.destructive, "{name}");
        assert_eq!(tool.meta.needs_approval_below, None, "{name}");
    }
}

#[test]
fn only_tools_with_a_project_argument_ask_for_roots() {
    assert!(find("diagnose_project").unwrap().takes_project());
    assert!(find("read_log").unwrap().takes_project());
    assert!(!find("list_projects").unwrap().takes_project());
}

/// `list_projects` is the read, not the Projects page's refresh: no vhost
/// write, no nginx reload.
#[test]
fn list_projects_only_scans() {
    let r = rig();

    let value = r.call("list_projects", json!({})).unwrap();

    assert_eq!(r.hosting.calls(), ["scan"]);
    let shop = &value["projects"][0];
    assert_eq!(shop["id"], "shop");
    assert_eq!(shop["url"], "http://shop.test");
    assert_eq!(shop["framework"], "Laravel");
    assert_eq!(shop["pinnedPhpVersion"], "8.3.20");
    // What only the UI needs isn't there.
    assert!(shop.get("openCount").is_none());
}

#[test]
fn get_status_gives_the_summary() {
    let r = rig();
    let value = r.call("get_status", json!({})).unwrap();
    assert!(value["services"].is_array());
    assert!(value["activeVersions"].is_object());
    assert_eq!(value["jobs"], json!([]));
}

#[test]
fn a_project_is_resolved_or_refused_with_the_choices() {
    let r = rig();

    let err = r
        .call("diagnose_project", json!({ "project": "nope" }))
        .unwrap_err()
        .to_string();
    assert!(err.contains("nope") && err.contains("shop"), "{err}");

    // Left out with no roots: required, with the choices.
    let err = r
        .call("diagnose_project", json!({}))
        .unwrap_err()
        .to_string();
    assert!(err.contains("say which project"), "{err}");
    assert!(err.contains("blog"), "{err}");
}

#[test]
fn the_roots_name_the_project_when_it_is_left_out() {
    let r = rig();
    let call = Call {
        ctx: &r.ctx,
        actor: Actor::Ui,
        args: &Map::new(),
        session: "s-1",
        jobs: &r.jobs,
        roots: &[r"C:\Rezure\www\blog\app".to_string()],
    };

    assert_eq!(project_arg(&call).unwrap().id, "blog");
}

#[test]
fn read_log_refuses_an_unknown_source_or_project_and_says_what_there_is() {
    let r = rig();
    r.ctx.logs.push("nginx", LogStream::Stderr, "started");

    let err = r
        .call("read_log", json!({ "source": "apache" }))
        .unwrap_err()
        .to_string();
    assert!(err.contains("apache") && err.contains("nginx"), "{err}");

    let err = r
        .call("read_log", json!({ "project": "nope" }))
        .unwrap_err()
        .to_string();
    assert!(err.contains("nope") && err.contains("shop"), "{err}");

    // A project with no dev server has no log of its own.
    let err = r
        .call("read_log", json!({ "project": "shop" }))
        .unwrap_err()
        .to_string();
    assert!(err.contains("dev-shop"), "{err}");

    let err = r.call("read_log", json!({})).unwrap_err().to_string();
    assert!(
        err.contains("say which log") && err.contains("nginx"),
        "{err}"
    );
}

#[test]
fn read_log_returns_the_last_lines_capped_and_filtered_by_level() {
    let r = rig();
    for i in 0..400 {
        r.ctx
            .logs
            .push("nginx", LogStream::Stderr, &format!("line {i}"));
    }
    r.ctx
        .logs
        .push("nginx", LogStream::Stderr, "[error] connect() failed");

    let value = r.call("read_log", json!({ "source": "nginx" })).unwrap();
    let lines = value["lines"].as_array().unwrap();
    assert_eq!(lines.len(), DEFAULT_LOG_LINES as usize);
    assert_eq!(lines.last().unwrap()["text"], "[error] connect() failed");

    let value = r
        .call("read_log", json!({ "source": "nginx", "lines": 5000 }))
        .unwrap();
    assert_eq!(
        value["lines"].as_array().unwrap().len(),
        MAX_LOG_LINES as usize
    );

    let value = r
        .call("read_log", json!({ "source": "nginx", "level": "error" }))
        .unwrap();
    let lines = value["lines"].as_array().unwrap();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["level"], "error");

    assert!(r
        .call("read_log", json!({ "source": "nginx", "level": "loud" }))
        .is_err());
    assert!(r
        .call("read_log", json!({ "source": "nginx", "lines": "ten" }))
        .is_err());
}

/// Every key holding a secret's value, by path: a field named like a
/// password or passphrase with text in it (`hasPassword: true` says only
/// that one is known, and `kind: "password"` names a way to sign in).
fn secret_fields(value: &Value, path: &str, found: &mut Vec<String>) {
    match value {
        Value::Object(fields) => {
            for (key, inner) in fields {
                let at = format!("{path}.{key}");
                let lower = key.to_lowercase();
                if (lower.contains("password") || lower.contains("passphrase")) && inner.is_string()
                {
                    found.push(at.clone());
                }
                secret_fields(inner, &at, found);
            }
        }
        Value::Array(items) => {
            for (index, inner) in items.iter().enumerate() {
                secret_fields(inner, &format!("{path}[{index}]"), found);
            }
        }
        _ => {}
    }
}

/// Reads this machine's saved connections (they aren't in `Ctx`), so a
/// failure names the offending fields only, never their contents.
#[test]
fn list_db_connections_never_carries_a_password() {
    let r = rig();
    let value = r.call("list_db_connections", json!({})).unwrap();
    let mut found = Vec::new();
    secret_fields(&value, "", &mut found);
    assert!(found.is_empty(), "secret fields in the answer: {found:?}");

    let mut planted = Vec::new();
    secret_fields(
        &json!({ "a": [{ "hasPassword": true, "password": "x", "auth": { "kind": "password" } }] }),
        "",
        &mut planted,
    );
    assert_eq!(planted, [".a[0].password"]);
}

#[test]
fn port_holder_takes_only_a_port_number() {
    let r = rig();
    for bad in [
        json!({}),
        json!({ "port": 0 }),
        json!({ "port": 70000 }),
        json!({ "port": "80" }),
    ] {
        assert!(r.call("port_holder", bad.clone()).is_err(), "{bad}");
    }
}

#[test]
fn list_available_versions_refuses_an_unknown_runtime() {
    let r = rig();
    let err = r
        .call("list_available_versions", json!({ "runtime": "ruby" }))
        .unwrap_err()
        .to_string();
    assert!(err.contains("ruby") && err.contains("php"), "{err}");
}

#[test]
fn inspect_db_dir_needs_a_path() {
    let r = rig();
    assert!(r.call("inspect_db_dir", json!({})).is_err());
    assert!(r
        .call("inspect_db_dir", json!({ "path": "relative\\mysql" }))
        .is_err());
}

#[test]
fn compact_releases_drops_downloads_and_checksums() {
    let compact = read::compact_releases(json!([
        { "version": "8.4.1", "downloadUrl": "https://x", "sha256": "ab", "latest": true, "installed": false }
    ]));
    assert_eq!(
        compact,
        json!([{ "version": "8.4.1", "latest": true, "installed": false }])
    );
}
