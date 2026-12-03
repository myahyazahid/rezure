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

/// Redis has one pinned build: asking for another is refused before
/// anything is downloaded, naming the one there is.
#[test]
fn install_version_offers_redis_as_its_one_pinned_build() {
    let r = rig();
    let pinned = crate::services::binaries::find(crate::services::redis::SERVICE_ID)
        .unwrap()
        .version;
    let err = r
        .call(
            "install_version",
            json!({ "runtime": "redis", "version": "7.2.4" }),
        )
        .unwrap_err()
        .to_string();
    assert!(err.contains("7.2.4") && err.contains(pinned), "{err}");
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

// ------------------------------------------------------------ TahapMCP-10

use std::sync::atomic::{AtomicBool, Ordering};

use crate::services::activity::{Domain, Entry};
use crate::services::mcp::approval::ApprovalSummary;
use crate::services::{Service, ServiceHandle, ServiceInfo, ServiceStatus};

/// A service that does what it's told, instantly.
struct FakeService {
    id: &'static str,
    category: &'static str,
    running: AtomicBool,
}

impl Service for FakeService {
    fn id(&self) -> &str {
        self.id
    }
    fn info(&self) -> ServiceInfo {
        ServiceInfo {
            id: self.id.to_string(),
            name: self.id.to_string(),
            category: self.category.to_string(),
            status: if self.running.load(Ordering::SeqCst) {
                ServiceStatus::Running
            } else {
                ServiceStatus::Stopped
            },
            version: "1.0".to_string(),
            port: 1,
            cpu_percent: None,
            cpu_history: Vec::new(),
            workers: None,
            ports: vec![1],
            installed: true,
            install_id: None,
            web_url: None,
            endpoint: None,
        }
    }
    fn start(&self) -> Result<ServiceInfo, AppError> {
        self.running.store(true, Ordering::SeqCst);
        Ok(self.info())
    }
    fn stop(&self) -> Result<ServiceInfo, AppError> {
        self.running.store(false, Ordering::SeqCst);
        Ok(self.info())
    }
}

fn rig_with_services() -> Rig {
    let services: Vec<ServiceHandle> = vec![
        Arc::new(FakeService {
            id: "nginx",
            category: "Web",
            running: AtomicBool::new(false),
        }),
        Arc::new(FakeService {
            id: "mariadb",
            category: "Database",
            running: AtomicBool::new(true),
        }),
    ];
    let hosting = Arc::new(FakeHosting::with(Vec::new()));
    let (ctx, _) = Ctx::for_test(ServiceManager::new(services));
    Rig {
        ctx: ctx.with_hosting(hosting.clone()),
        hosting,
        jobs: Jobs::new(),
    }
}

fn claude() -> Actor {
    Actor::Mcp {
        client: "Claude Code".to_string(),
    }
}

fn last_entry(ctx: &Ctx) -> Entry {
    ctx.activity.after(0).pop().expect("an activity entry")
}

#[test]
fn every_new_tool_is_in_the_registry() {
    for tool in manage::TOOLS
        .iter()
        .chain(destructive::TOOLS)
        .chain(data_out::TOOLS)
    {
        assert!(find(tool.name).is_some(), "{} isn't registered", tool.name);
    }
    // 4 from TahapMCP-04/06, 14 read tools, and the three groups.
    assert_eq!(
        REGISTRY.len(),
        4 + 14 + manage::TOOLS.len() + destructive::TOOLS.len() + data_out::TOOLS.len()
    );
}

/// Each tool's level, approval and hints, as the TahapMCP-10 tables say.
#[test]
fn levels_and_hints_follow_the_tables() {
    use Level::{Full, Manage};
    // (name, min level, approval below, destructive, idempotent, open world)
    type Row = (&'static str, Level, Option<Level>, bool, bool, bool);
    let table: &[Row] = &[
        ("start_service", Manage, None, false, true, false),
        ("stop_service", Manage, None, false, true, false),
        ("restart_service", Manage, None, false, true, false),
        ("force_stop_service", Manage, None, true, false, false),
        ("start_dev_server", Manage, None, false, true, false),
        ("stop_dev_server", Manage, None, false, true, false),
        ("stop_all_dev_servers", Manage, None, false, true, false),
        (
            "install_dev_dependencies",
            Manage,
            None,
            false,
            false,
            false,
        ),
        ("free_port", Manage, None, true, false, false),
        ("set_active_version", Manage, None, false, true, false),
        ("install_version", Manage, None, false, false, true),
        ("set_project_php_version", Manage, None, false, true, false),
        ("set_project_node_version", Manage, None, false, true, false),
        ("set_project_framework", Manage, None, false, true, false),
        ("create_project", Manage, None, false, false, true),
        ("link_project", Manage, None, false, false, false),
        ("unlink_project", Manage, None, false, false, false),
        ("sync_hosts", Manage, None, false, true, false),
        ("share_project", Manage, None, false, false, true),
        ("stop_sharing", Manage, None, false, true, false),
        ("set_php_extension", Manage, None, false, true, false),
        ("install_php_extension", Manage, None, false, false, true),
        ("enable_php_path", Manage, None, false, true, false),
        ("disable_php_path", Manage, None, false, true, false),
        ("create_database", Manage, None, false, false, false),
        ("create_postgres_role", Manage, None, false, false, false),
        ("switch_db_profile", Manage, None, false, false, false),
        ("use_local_db_profile", Manage, None, false, true, false),
        ("add_db_profile", Manage, None, false, false, false),
        ("use_db_connection", Manage, None, false, true, false),
        ("add_db_connection", Manage, None, false, false, false),
        ("test_db_connection", Manage, None, false, true, false),
        ("cancel_job", Manage, None, false, false, false),
        ("drop_database", Manage, Some(Full), true, false, false),
        ("delete_project", Manage, Some(Full), true, false, false),
        ("drop_postgres_role", Manage, Some(Full), true, false, false),
        ("remove_version", Manage, Some(Full), true, false, false),
        ("remove_db_profile", Manage, Some(Full), true, false, false),
        (
            "remove_db_connection",
            Manage,
            Some(Full),
            true,
            false,
            false,
        ),
        (
            "recreate_localdb_instance",
            Manage,
            Some(Full),
            true,
            false,
            false,
        ),
        (
            "switch_localdb_release",
            Manage,
            Some(Full),
            true,
            false,
            false,
        ),
        ("export_database", Full, None, false, false, false),
        ("import_sql", Full, None, true, false, false),
        ("set_db_connection_password", Full, None, true, false, false),
        ("set_postgres_role_password", Full, None, true, false, false),
        ("submit_ticket", Full, None, false, false, true),
        ("update_settings", Full, None, false, false, false),
    ];
    for &(name, min, approval, destructive, idempotent, open_world) in table {
        let tool = find(name).unwrap_or_else(|| panic!("no tool {name}"));
        let hints = tool.meta.annotations;
        assert_eq!(tool.meta.min_level, min, "{name}: level");
        assert_eq!(tool.meta.needs_approval_below, approval, "{name}: approval");
        assert!(!hints.read_only, "{name}: read-only");
        assert_eq!(hints.destructive, destructive, "{name}: destructive");
        assert_eq!(hints.idempotent, idempotent, "{name}: idempotent");
        assert_eq!(hints.open_world, open_world, "{name}: open world");
    }
}

/// Every tool that needs approval below some level says what a call
/// would do; nothing else has a summary.
#[test]
fn exactly_the_destructive_tools_have_a_summary() {
    for tool in REGISTRY {
        assert_eq!(
            tool.summary.is_some(),
            tool.meta.needs_approval_below.is_some(),
            "{}",
            tool.name
        );
    }
}

#[test]
fn the_service_tools_act_as_the_ai_app_and_answer_with_the_state_after() {
    let r = rig_with_services();

    let started = r
        .call("start_service", json!({ "service": "nginx" }))
        .unwrap();
    assert_eq!(started["service"]["status"], "running");
    let entry = last_entry(&r.ctx);
    assert_eq!(entry.actor, claude());
    assert_eq!(entry.domain, Domain::Services);
    assert_eq!(
        (entry.action.as_str(), entry.target.as_str()),
        ("start", "nginx")
    );

    let restarted = r
        .call("restart_service", json!({ "service": "nginx" }))
        .unwrap();
    assert_eq!(restarted["service"]["status"], "running");
    assert_eq!(last_entry(&r.ctx).action, "restart");

    let stopped = r
        .call("stop_service", json!({ "service": "nginx" }))
        .unwrap();
    assert_eq!(stopped["service"]["status"], "stopped");
    assert_eq!(last_entry(&r.ctx).actor, claude());

    let err = r
        .call("start_service", json!({ "service": "apache" }))
        .unwrap_err()
        .to_string();
    assert!(err.contains("apache") && err.contains("nginx"), "{err}");
}

/// Redis is one more service to the tools: started and stopped by id
/// through the same resolver, with nothing special in the MCP layer.
#[test]
fn redis_is_started_and_stopped_like_any_other_service() {
    let services: Vec<ServiceHandle> = vec![Arc::new(FakeService {
        id: "redis",
        category: "Cache",
        running: AtomicBool::new(false),
    })];
    let hosting = Arc::new(FakeHosting::with(Vec::new()));
    let (ctx, _) = Ctx::for_test(ServiceManager::new(services));
    let r = Rig {
        ctx: ctx.with_hosting(hosting.clone()),
        hosting,
        jobs: Jobs::new(),
    };

    let started = r
        .call("start_service", json!({ "service": "redis" }))
        .unwrap();
    assert_eq!(started["service"]["status"], "running");
    assert_eq!(
        (
            last_entry(&r.ctx).action.as_str(),
            last_entry(&r.ctx).target.as_str()
        ),
        ("start", "redis")
    );
    let stopped = r
        .call("stop_service", json!({ "service": "redis" }))
        .unwrap();
    assert_eq!(stopped["service"]["status"], "stopped");
}

/// Nginx, PHP (stopped) and the database, serving two projects.
fn rig_with_web_and_php() -> Rig {
    let service = |id: &'static str, category: &'static str, running: bool| -> ServiceHandle {
        Arc::new(FakeService {
            id,
            category,
            running: AtomicBool::new(running),
        })
    };
    let services = vec![
        service("nginx", "Web", false),
        service("php", "Runtime", false),
        service("mariadb", "Database", true),
    ];
    let hosting = Arc::new(FakeHosting::with(vec![
        project("shop", r"C:\Rezure\www\shop"),
        project("blog", r"C:\Rezure\www\blog"),
    ]));
    let (ctx, _) = Ctx::for_test(ServiceManager::new(services));
    Rig {
        ctx: ctx.with_hosting(hosting.clone()),
        hosting,
        jobs: Jobs::new(),
    }
}

/// A service tool answers with what an AI app can use: where it listens,
/// not the Services page's CPU history, workers or install ids.
#[test]
fn a_service_answer_leaves_out_what_only_the_page_draws() {
    let r = rig_with_services();

    let answer = r
        .call("start_service", json!({ "service": "nginx" }))
        .unwrap();

    let service = answer["service"].as_object().unwrap();
    let mut keys: Vec<&str> = service.keys().map(String::as_str).collect();
    keys.sort();
    assert_eq!(keys, ["id", "name", "ports", "status", "version"]);
}

/// Nginx up with PHP down says so, instead of leaving a failing `.test`
/// URL to guess at; and once Nginx is up, where the projects open.
#[test]
fn starting_nginx_without_php_says_what_that_means_and_lists_the_urls() {
    let r = rig_with_web_and_php();

    let answer = r
        .call("start_service", json!({ "service": "nginx" }))
        .unwrap();

    let notes = answer["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 1);
    let note = notes[0].as_str().unwrap();
    assert!(note.contains("PHP isn't"), "{note}");
    assert!(note.contains("start_service php"), "{note}");
    let urls = &answer["projectUrls"]["urls"];
    assert_eq!(urls, &json!(["http://shop.test", "http://blog.test"]));

    // PHP up too: nothing to say any more.
    let php = r
        .call("start_service", json!({ "service": "php" }))
        .unwrap();
    assert!(php.get("notes").is_none(), "{php}");
    assert!(php.get("projectUrls").is_none(), "only Nginx lists them");

    // Nginx down: no project opens at all.
    let stopped = r
        .call("stop_service", json!({ "service": "nginx" }))
        .unwrap();
    let note = stopped["notes"][0].as_str().unwrap();
    assert!(note.starts_with("Nginx isn't running"), "{note}");
    assert!(stopped.get("projectUrls").is_none());
}

/// The database server's id is `mariadb` whatever it runs: the answer and
/// `get_status` name the engine outright.
#[test]
fn the_database_service_names_its_engine() {
    let r = rig_with_web_and_php();

    let restarted = r
        .call("restart_service", json!({ "service": "mariadb" }))
        .unwrap();
    assert!(restarted["service"]["engine"].is_string(), "{restarted}");
    let nginx = r
        .call("start_service", json!({ "service": "nginx" }))
        .unwrap();
    assert!(nginx["service"].get("engine").is_none());

    let status = r.call("get_status", json!({})).unwrap();
    let rows = status["services"].as_array().unwrap();
    let database = rows.iter().find(|row| row["id"] == "mariadb").unwrap();
    assert!(database["engine"].is_string(), "{database}");
    assert!(rows
        .iter()
        .filter(|row| row["id"] != "mariadb")
        .all(|row| row.get("engine").is_none()));
    // PHP is still down with Nginx up: get_status says so too.
    assert!(status["notes"][0].as_str().unwrap().contains("PHP isn't"));
}

#[test]
fn force_stopping_a_database_warns_of_crash_recovery() {
    let r = rig_with_services();

    let answer = r
        .call("force_stop_service", json!({ "service": "mariadb" }))
        .unwrap();

    assert!(answer["note"].as_str().unwrap().contains("crash recovery"));
    assert_eq!(last_entry(&r.ctx).action, "force_stop");
    let web = r
        .call("force_stop_service", json!({ "service": "nginx" }))
        .unwrap();
    assert!(web.get("note").is_none());
}

/// A port held by something that isn't Rezure's — this very test process —
/// is reported, never killed (we'd not be here to check otherwise).
#[cfg(windows)]
#[test]
fn free_port_leaves_a_foreign_holder_running() {
    let r = rig_with_services();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();

    let answer = r.call("free_port", json!({ "port": port })).unwrap();

    assert!(answer["stopped"].is_null(), "{answer}");
    assert_eq!(answer["holder"]["kind"], "foreign", "{answer}");
    assert_eq!(last_entry(&r.ctx).actor, claude());
    drop(listener);
}

#[test]
fn update_settings_never_touches_the_access_level_or_usage_sharing() {
    let r = rig();

    for locked in [
        json!({ "mcpAccess": "full" }),
        json!({ "shareUsageData": false }),
    ] {
        let err = r
            .call("update_settings", json!({ "settings": locked }))
            .unwrap_err();
        assert!(matches!(err, AppError::SettingLocked { .. }), "{err:?}");
    }
    let err = r
        .call("update_settings", json!({ "settings": { "volume": 11 } }))
        .unwrap_err()
        .to_string();
    assert!(err.contains("volume"), "{err}");
    assert!(r.call("update_settings", json!({})).is_err());

    let after = r
        .call(
            "update_settings",
            json!({ "settings": { "notifyOnCrash": false } }),
        )
        .unwrap();
    assert_eq!(after["notifyOnCrash"], false);
    assert_eq!(last_entry(&r.ctx).actor, claude());
}

#[test]
fn remove_version_refuses_anything_but_php_and_says_why() {
    let r = rig();
    let err = r
        .call(
            "remove_version",
            json!({ "runtime": "node", "version": "22.1.0" }),
        )
        .unwrap_err()
        .to_string();
    assert!(err.contains("only PHP versions can be removed"), "{err}");
    assert!(err.contains("node"), "{err}");

    let summary = find("remove_version").unwrap().summary.unwrap();
    let args = json!({ "runtime": "postgres", "version": "17" });
    let err = summary(&Call {
        ctx: &r.ctx,
        actor: claude(),
        args: args.as_object().unwrap(),
        session: "s-1",
        jobs: &r.jobs,
        roots: &[],
    })
    .unwrap_err();
    assert!(err.to_string().contains("only PHP"), "{err}");
}

fn summarize(r: &Rig, name: &str, args: Value) -> Result<ApprovalSummary, AppError> {
    let summary = find(name).unwrap().summary.unwrap();
    summary(&Call {
        ctx: &r.ctx,
        actor: claude(),
        args: args.as_object().unwrap(),
        session: "s-1",
        jobs: &r.jobs,
        roots: &[],
    })
}

/// The approval for deleting a project counts what's really in its folder.
#[test]
fn delete_project_asks_with_the_folders_real_size() {
    let dir = std::env::temp_dir().join(format!("rezure-mcp-delete-{}", std::process::id()));
    std::fs::create_dir_all(dir.join(".git")).unwrap();
    std::fs::write(dir.join("index.php"), vec![b'x'; 2048]).unwrap();
    std::fs::write(dir.join(".git").join("HEAD"), b"ref").unwrap();
    let path = dir.display().to_string();
    let mut linked = project("elsewhere", r"D:\work\elsewhere");
    linked.kind = ProjectKind::Linked;
    let hosting = Arc::new(FakeHosting::with(vec![project("shop", &path), linked]));
    let (ctx, _) = Ctx::for_test(ServiceManager::new(Vec::new()));
    let r = Rig {
        ctx: ctx.with_hosting(hosting.clone()),
        hosting,
        jobs: Jobs::new(),
    };

    let summary = summarize(&r, "delete_project", json!({ "project": "shop" })).unwrap();

    assert_eq!(summary.action, format!("Delete project shop ({path})"));
    let impact = summary.impact.unwrap();
    assert!(
        impact.starts_with("2.0 KB in 2 files, including its Git history (.git)"),
        "{impact}"
    );
    // A linked project isn't deleted at all: nothing to ask.
    let err = summarize(&r, "delete_project", json!({ "project": "elsewhere" }))
        .unwrap_err()
        .to_string();
    assert!(err.contains("unlink_project"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_connection_from_the_ai_never_carries_a_password() {
    let r = rig();
    let args = json!({
        "name": "staging",
        "kind": "mysql",
        "host": "10.0.0.5",
        "port": 3306,
        "user": "app",
        "password": "hunter2",
        "sshPassword": "hunter2",
    });
    let request = manage::connection_request(&Call {
        ctx: &r.ctx,
        actor: claude(),
        args: args.as_object().unwrap(),
        session: "s-1",
        jobs: &r.jobs,
        roots: &[],
    })
    .unwrap();

    assert_eq!(request.password, None);
    assert_eq!(request.ssh_password, None);
    assert!(request.ssh.is_none());
    assert_eq!(request.save_password, Some(false));
    assert!(!(manage::ADD_DB_CONNECTION.input_schema)()["properties"]
        .as_object()
        .unwrap()
        .contains_key("password"));
}

#[test]
fn a_ticket_from_the_ai_takes_no_attachments() {
    let schema = (data_out::SUBMIT_TICKET.input_schema)();
    assert!(schema["properties"].get("attachment_paths").is_none());
    assert!(schema["properties"].get("attachmentPaths").is_none());
    assert_eq!(schema["additionalProperties"], false);
}

#[test]
fn version_tools_take_only_runtimes_they_know() {
    let r = rig();
    let err = r
        .call(
            "install_version",
            json!({ "runtime": "ruby", "version": "3" }),
        )
        .unwrap_err()
        .to_string();
    assert!(err.contains("ruby") && err.contains("mariadb"), "{err}");
    // MariaDB versions follow the database profile, not set_active_version.
    let err = r
        .call(
            "set_active_version",
            json!({ "runtime": "mariadb", "version": "11.4" }),
        )
        .unwrap_err()
        .to_string();
    assert!(err.contains("composer"), "{err}");
}
