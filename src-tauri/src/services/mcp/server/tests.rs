//! The server driven by a real MCP client (`rmcp`'s, dev-only) over an
//! in-memory stream — everything but the pipe itself, which `pipe`'s own
//! tests cover.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use rmcp::model::{
    CallToolRequestParams, CallToolResult, ClientConfig, NumberOrString, ProtocolVersion,
    ReadResourceRequestParams, RequestMetaObject, ResourceContents,
};
use rmcp::service::{NotificationContext, RunningService};
use rmcp::{ClientHandler, ClientLifecycleMode, ClientServiceExt, RoleClient};
use serde_json::{json, Value};

use super::*;
use crate::db::mcp_calls;
use crate::services::mcp::access::ToolMeta;
use crate::services::{mcp, ServiceManager};

fn echo(call: &tools::Call<'_>) -> Result<Value, AppError> {
    Ok(json!({ "args": call.args, "actor": call.actor }))
}

fn fails(_call: &tools::Call<'_>) -> Result<Value, AppError> {
    Err(AppError::DatabaseQueryFailed(
        "could not reach mysql://root:hunter2@127.0.0.1/shop".to_string(),
    ))
}

fn leaks(_call: &tools::Call<'_>) -> Result<Value, AppError> {
    Ok(json!({
        "env": "APP_NAME=shop\nDB_PASSWORD=hunter2",
        "connection": { "name": "staging", "password": "hunter2" },
    }))
}

fn schema() -> Value {
    json!({ "type": "object" })
}

/// One tool of each kind, plus two that misbehave.
static TEST_TOOLS: &[ToolDef] = &[
    ToolDef {
        name: "test_read",
        title: "read",
        description: "reads",
        meta: ToolMeta::read(),
        job: JobKind::Quick,
        input_schema: schema,
        run: echo,
    },
    ToolDef {
        name: "test_manage",
        title: "manage",
        description: "manages",
        meta: ToolMeta::manage(),
        job: JobKind::Quick,
        input_schema: schema,
        run: echo,
    },
    ToolDef {
        name: "test_destructive",
        title: "destructive",
        description: "destroys",
        meta: ToolMeta::destructive(),
        job: JobKind::Quick,
        input_schema: schema,
        run: echo,
    },
    ToolDef {
        name: "test_fails",
        title: "fails",
        description: "fails",
        meta: ToolMeta::read(),
        job: JobKind::Quick,
        input_schema: schema,
        run: fails,
    },
    ToolDef {
        name: "test_leaks",
        title: "leaks",
        description: "returns secrets",
        meta: ToolMeta::read(),
        job: JobKind::Quick,
        input_schema: schema,
        run: leaks,
    },
];

/// A client that counts the tool-list changes it hears about.
#[derive(Clone)]
struct Client {
    name: &'static str,
    version: ProtocolVersion,
    list_changes: Arc<AtomicUsize>,
    progress_seen: Arc<AtomicUsize>,
}

impl ClientHandler for Client {
    fn get_info(&self) -> ClientConfig {
        let mut info = ClientConfig::default();
        info.client_info = Implementation::new(self.name, "1.0");
        info.protocol_version = self.version.clone();
        info
    }

    async fn on_tool_list_changed(&self, _context: NotificationContext<RoleClient>) {
        self.list_changes.fetch_add(1, Ordering::SeqCst);
    }

    async fn on_progress(
        &self,
        _params: ProgressNotificationParam,
        _context: NotificationContext<RoleClient>,
    ) {
        self.progress_seen.fetch_add(1, Ordering::SeqCst);
    }
}

struct Rig {
    ctx: Ctx,
    client: RunningService<RoleClient, Client>,
    list_changes: Arc<AtomicUsize>,
    progress_seen: Arc<AtomicUsize>,
    jobs: Jobs,
    server: tokio::task::JoinHandle<()>,
}

/// A server at `level` with [`TEST_TOOLS`], and a client that opened with
/// `initialize` (MCP 2025-11-25) connected to it.
async fn rig(level: Level) -> Rig {
    rig_with(
        level,
        ClientLifecycleMode::Initialize,
        ProtocolVersion::V_2025_11_25,
    )
    .await
}

async fn rig_with(level: Level, mode: ClientLifecycleMode, version: ProtocolVersion) -> Rig {
    rig_on(TEST_TOOLS, level, mode, version).await
}

async fn rig_on(
    tools: &'static [ToolDef],
    level: Level,
    mode: ClientLifecycleMode,
    version: ProtocolVersion,
) -> Rig {
    let (ctx, _) = Ctx::for_test(ServiceManager::new(Vec::new()));
    if level != Level::Off {
        mcp::set_access(&ctx, level, Actor::Ui).unwrap();
    }
    let (server_side, client_side) = tokio::io::duplex(64 * 1024);
    let jobs = Jobs::new();
    let mut server = RezureServer::with_tools(ctx.clone(), jobs.clone(), tools);
    // Short waits, so a test sees a call outlast its wait in well under a
    // second.
    server.waits = Waits {
        plain: Duration::from_millis(300),
        with_progress: Duration::from_millis(1500),
    };
    let server = tokio::spawn(serve_with(server, server_side, CancellationToken::new()));
    let list_changes = Arc::new(AtomicUsize::new(0));
    let progress_seen = Arc::new(AtomicUsize::new(0));
    let client = Client {
        name: "Claude Code",
        version,
        list_changes: list_changes.clone(),
        progress_seen: progress_seen.clone(),
    }
    .serve_with_lifecycle(client_side, mode)
    .await
    .expect("the client connects");
    Rig {
        ctx,
        client,
        list_changes,
        progress_seen,
        jobs,
        server,
    }
}

impl Rig {
    async fn tool_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .client
            .list_tools(None)
            .await
            .unwrap()
            .tools
            .into_iter()
            .map(|tool| tool.name.to_string())
            .collect();
        names.sort();
        names
    }

    async fn call(&self, name: &'static str, args: Value) -> CallToolResult {
        let Value::Object(args) = args else {
            panic!("arguments must be an object");
        };
        self.client
            .call_tool(CallToolRequestParams::new(name).with_arguments(args))
            .await
            .unwrap()
    }

    fn history(&self) -> Vec<mcp_calls::McpCall> {
        mcp_calls::list(&lock(&self.ctx.db().unwrap().0), 100).unwrap()
    }
}

fn text_of(result: &CallToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|block| block.as_text().map(|text| text.text.clone()))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Waits up to a second for `done`.
async fn eventually(mut done: impl FnMut() -> bool) -> bool {
    for _ in 0..100 {
        if done() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    false
}

#[tokio::test]
async fn the_handshake_names_rezure_and_gives_the_instructions() {
    let r = rig(Level::ReadOnly).await;

    let info = r.client.peer_info().expect("initialized");
    let server = info.server_info.as_ref().expect("server info");
    assert_eq!(server.name, SERVER_NAME);
    assert!(info
        .instructions
        .as_deref()
        .unwrap_or_default()
        .contains("not Laragon or XAMPP"));
    assert!(info.capabilities.tools.is_some());
}

#[tokio::test]
async fn the_tool_list_follows_the_level() {
    let r = rig(Level::ReadOnly).await;
    assert_eq!(
        r.tool_names().await,
        ["test_fails", "test_leaks", "test_read"]
    );

    mcp::set_access(&r.ctx, Level::Manage, Actor::Ui).unwrap();
    assert_eq!(
        r.tool_names().await,
        [
            "test_destructive",
            "test_fails",
            "test_leaks",
            "test_manage",
            "test_read"
        ]
    );
}

#[tokio::test]
async fn a_tool_above_the_level_is_refused_when_called_anyway() {
    let r = rig(Level::ReadOnly).await;

    let result = r.call("test_manage", json!({})).await;

    assert_eq!(result.is_error, Some(true));
    let message = text_of(&result);
    assert!(message.contains("Manage"), "{message}");
    assert!(message.contains("Read-only"), "{message}");
    let history = r.history();
    assert_eq!(history[0].tool, "test_manage");
    assert_eq!(history[0].outcome, "error");
}

#[tokio::test]
async fn a_destructive_tool_at_manage_is_never_let_through_without_approval() {
    let r = rig(Level::Manage).await;

    let result = r
        .call("test_destructive", json!({ "database": "shop" }))
        .await;

    assert_eq!(result.is_error, Some(true));
    assert!(
        text_of(&result).contains("approval"),
        "{}",
        text_of(&result)
    );
    assert_eq!(r.history()[0].approval, "denied");
}

#[tokio::test]
async fn a_call_runs_as_the_app_and_is_recorded() {
    let r = rig(Level::Manage).await;

    let result = r.call("test_manage", json!({ "service": "nginx" })).await;

    assert_eq!(result.is_error, Some(false));
    let value = result.structured_content.expect("structured");
    assert_eq!(value["args"]["service"], "nginx");
    assert_eq!(
        value["actor"],
        json!({ "kind": "mcp", "client": "Claude Code" })
    );
    let history = r.history();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].client, "Claude Code");
    assert_eq!(history[0].outcome, "ok");
    assert_eq!(history[0].approval, "not_needed");
    assert!(history[0].args.contains("nginx"));
}

#[tokio::test]
async fn a_failing_tool_answers_with_is_error_and_a_redacted_message() {
    let r = rig(Level::ReadOnly).await;

    let result = r.call("test_fails", json!({ "password": "hunter2" })).await;

    assert_eq!(result.is_error, Some(true));
    let message = text_of(&result);
    assert!(message.contains("mysql://root:[redacted]@"), "{message}");
    assert!(!message.contains("hunter2"), "{message}");
    // The connection survives the failure.
    assert!(!r.tool_names().await.is_empty());
    let history = r.history();
    assert!(!history[0].args.contains("hunter2"), "{}", history[0].args);
    assert!(!history[0].message.as_deref().unwrap().contains("hunter2"));
}

#[tokio::test]
async fn secrets_in_a_result_are_redacted() {
    let r = rig(Level::ReadOnly).await;

    let result = r.call("test_leaks", json!({})).await;

    let everything = format!("{}{:?}", text_of(&result), result.structured_content);
    assert!(!everything.contains("hunter2"), "{everything}");
    let value = result.structured_content.unwrap();
    assert_eq!(value["connection"]["password"], "[redacted]");
    assert!(value["env"].as_str().unwrap().contains("APP_NAME=shop"));
}

#[tokio::test]
async fn an_unknown_tool_lists_what_there_is() {
    let r = rig(Level::ReadOnly).await;

    let result = r.call("drop_everything", json!({})).await;

    assert_eq!(result.is_error, Some(true));
    assert!(
        text_of(&result).contains("test_read"),
        "{}",
        text_of(&result)
    );
}

#[tokio::test]
async fn a_level_change_tells_the_client_its_tools_changed() {
    let r = rig(Level::ReadOnly).await;
    assert_eq!(r.list_changes.load(Ordering::SeqCst), 0);

    mcp::set_access(&r.ctx, Level::Full, Actor::Ui).unwrap();

    assert!(eventually(|| r.list_changes.load(Ordering::SeqCst) == 1).await);
}

#[tokio::test]
async fn turning_mcp_off_closes_the_session() {
    let r = rig(Level::ReadOnly).await;

    mcp::set_access(&r.ctx, Level::Off, Actor::Ui).unwrap();

    tokio::time::timeout(Duration::from_secs(5), r.server)
        .await
        .expect("the session ends")
        .unwrap();
    assert!(r.client.list_tools(None).await.is_err());
}

#[tokio::test]
async fn the_resources_are_listed_and_unknown_ones_refused() {
    let r = rig(Level::ReadOnly).await;

    let uris: Vec<String> = r
        .client
        .list_resources(None)
        .await
        .unwrap()
        .resources
        .into_iter()
        .map(|resource| resource.uri)
        .collect();
    assert_eq!(uris, [GUIDE_URI, MACHINE_URI, STATUS_URI]);

    let status = r
        .client
        .read_resource(ReadResourceRequestParams::new(STATUS_URI))
        .await
        .unwrap();
    let ResourceContents::TextResourceContents { text, .. } = &status.contents[0] else {
        panic!("status is text");
    };
    assert_eq!(
        serde_json::from_str::<Value>(text).unwrap()["accessLevel"],
        "readOnly"
    );

    assert!(r
        .client
        .read_resource(ReadResourceRequestParams::new("rezure://nope"))
        .await
        .is_err());
}

/// A 2026-07-28 client never sends `initialize`: it names itself on every
/// request, and is served all the same.
#[tokio::test]
async fn a_client_without_initialize_is_served_and_named() {
    let r = rig_with(
        Level::Manage,
        ClientLifecycleMode::Discover {
            preferred_versions: vec![ProtocolVersion::V_2026_07_28],
        },
        ProtocolVersion::V_2026_07_28,
    )
    .await;

    assert!(r.tool_names().await.contains(&"test_manage".to_string()));
    let result = r.call("test_manage", json!({})).await;
    assert_eq!(
        result.structured_content.unwrap()["actor"]["client"],
        "Claude Code"
    );
}

#[test]
fn a_client_name_comes_from_the_request_first() {
    assert_eq!(
        client_name(Some("Cursor".into()), Some("old".into())),
        "Cursor"
    );
    assert_eq!(
        client_name(Some("  ".into()), Some("Claude".into())),
        "Claude"
    );
    assert_eq!(client_name(None, None), UNNAMED_CLIENT);
}

// ------------------------------------------------------------------ jobs

fn done_at_once(_call: &tools::Call<'_>) -> Result<Value, AppError> {
    Ok(json!({ "installed": "8.4.1" }))
}

/// An install stand-in: reports progress under the job's claimed id, and
/// runs `rounds` × 10 ms unless it's stopped first.
fn installs(call: &tools::Call<'_>) -> Result<Value, AppError> {
    let progress = call.ctx.progress(call.actor.clone());
    let rounds = call
        .args
        .get("rounds")
        .and_then(Value::as_u64)
        .unwrap_or(1000);
    for round in 0..rounds {
        progress.step("downloading", Some((round * 100 / rounds) as u8), None);
        progress.check_cancelled("installing PHP 8.4.1")?;
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(json!({ "installed": "8.4.1" }))
}

/// Two tools that run as jobs, plus the job tools themselves.
static JOB_TOOLS: &[ToolDef] = &[
    ToolDef {
        name: "test_quick_install",
        title: "quick install",
        description: "done at once",
        meta: ToolMeta::manage(),
        job: JobKind::Long,
        input_schema: schema,
        run: done_at_once,
    },
    ToolDef {
        name: "test_install",
        title: "install",
        description: "takes a while",
        meta: ToolMeta::manage(),
        job: JobKind::Cancellable,
        input_schema: schema,
        run: installs,
    },
    tools::REGISTRY[1],
    tools::REGISTRY[2],
    tools::REGISTRY[3],
];

async fn job_rig() -> Rig {
    rig_on(
        JOB_TOOLS,
        Level::Manage,
        ClientLifecycleMode::Initialize,
        ProtocolVersion::V_2025_11_25,
    )
    .await
}

impl Rig {
    /// Calls `get_job` until `job_id` isn't running, or a few seconds pass.
    async fn settled(&self, job_id: &str) -> Value {
        for _ in 0..750 {
            let view = self
                .call("get_job", json!({ "job_id": job_id }))
                .await
                .structured_content
                .unwrap();
            if view["status"] != "running" {
                return view;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("{job_id} never finished");
    }
}

#[tokio::test]
async fn a_job_done_within_the_wait_answers_like_any_tool() {
    let r = job_rig().await;

    let result = r.call("test_quick_install", json!({})).await;

    assert_eq!(result.is_error, Some(false));
    let value = result.structured_content.unwrap();
    assert_eq!(value, json!({ "installed": "8.4.1" }));
    assert!(value.get("jobId").is_none());
}

#[tokio::test]
async fn a_job_that_outlasts_the_wait_answers_with_its_id_and_is_followed_with_get_job() {
    let r = job_rig().await;

    let started = r
        // ~3 s of work: longer than either wait (rmcp's client sends a
        // progress token of its own, so the longer one applies).
        .call("test_install", json!({ "rounds": 300 }))
        .await
        .structured_content
        .unwrap();
    assert_eq!(started["status"], "running", "{started}");
    assert_eq!(started["cancellable"], true);
    let job_id = started["jobId"].as_str().unwrap().to_string();
    assert_eq!(started["progress"]["step"], "downloading");
    // The operation the UI shows is the same one, under the same id.
    assert!(r.ctx.operations.get(&job_id).is_some());

    let done = r.settled(&job_id).await;
    assert_eq!(done["status"], "succeeded");
    assert_eq!(done["result"], json!({ "installed": "8.4.1" }));

    let listed = r
        .call("list_jobs", json!({}))
        .await
        .structured_content
        .unwrap();
    assert_eq!(listed["jobs"][0]["jobId"], job_id.as_str());
}

/// A client that sent a `progressToken` hears where the job is at while the
/// call waits — and waits longer before falling back to a job id.
#[tokio::test]
async fn a_progress_token_brings_progress_notifications() {
    let r = job_rig().await;
    let Value::Object(args) = json!({ "rounds": 50 }) else {
        unreachable!()
    };
    let mut request = CallToolRequestParams::new("test_install").with_arguments(args);
    request.meta = Some(RequestMetaObject::with_progress_token(ProgressToken(
        NumberOrString::Number(7),
    )));

    let result = r.client.call_tool(request).await.unwrap();

    // 500 ms of work fits the longer wait: the result itself comes back.
    assert_eq!(
        result.structured_content.unwrap(),
        json!({ "installed": "8.4.1" })
    );
    assert!(eventually(|| r.progress_seen.load(Ordering::SeqCst) > 0).await);
}

#[tokio::test]
async fn cancel_job_stops_the_job() {
    let r = job_rig().await;
    let started = r
        .call("test_install", json!({}))
        .await
        .structured_content
        .unwrap();
    let job_id = started["jobId"].as_str().unwrap().to_string();

    let cancelled = r.call("cancel_job", json!({ "job_id": job_id })).await;
    assert_eq!(cancelled.is_error, Some(false));

    let done = r.settled(&job_id).await;
    assert_eq!(done["status"], "cancelled");
    assert!(done["stoppedBy"].as_str().unwrap().contains("Claude Code"));
}

/// The install's Cancel button in Rezure pulls the job's own token: the AI
/// app reads it as the user's doing.
#[tokio::test]
async fn a_job_stopped_from_rezure_reads_interrupted_by_user() {
    let r = job_rig().await;
    let started = r
        .call("test_install", json!({}))
        .await
        .structured_content
        .unwrap();
    let job_id = started["jobId"].as_str().unwrap().to_string();

    assert!(r.ctx.operations.cancel(&job_id, Actor::Ui));

    let done = r.settled(&job_id).await;
    assert_eq!(done["status"], "interrupted_by_user");
    assert_eq!(r.jobs.running().len(), 0);
}

#[tokio::test]
async fn an_unknown_job_id_lists_the_sessions_jobs() {
    let r = job_rig().await;

    let result = r.call("get_job", json!({ "job_id": "nope" })).await;

    assert_eq!(result.is_error, Some(true));
    assert!(text_of(&result).contains("nope"), "{}", text_of(&result));
    let missing = r.call("get_job", json!({})).await;
    assert!(
        text_of(&missing).contains("job_id"),
        "{}",
        text_of(&missing)
    );
}
