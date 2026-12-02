//! The server driven by a real MCP client (`rmcp`'s, dev-only) over an
//! in-memory stream — everything but the pipe itself, which `pipe`'s own
//! tests cover.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use rmcp::model::GetPromptRequestParams as PromptRequest;
#[allow(deprecated)]
use rmcp::model::ListRootsResult;
use rmcp::model::{
    CallToolRequestParams, CallToolResult, ClientConfig, NumberOrString, ProtocolVersion,
    ReadResourceRequestParams, RequestMetaObject, ResourceContents,
    ResourceUpdatedNotificationParam, RootsCapabilities, ServerNotification,
    SubscribeRequestParams,
};
use rmcp::model::{
    ElicitRequestParams, ElicitResult, ElicitationAction, ElicitationCapability,
    FormElicitationCapability, InputResponses,
};
use rmcp::service::RequestContext as ClientRequestContext;
use rmcp::service::{NotificationContext, RunningService};
use rmcp::{ClientHandler, ClientLifecycleMode, ClientServiceExt, RoleClient};
use serde_json::{json, Value};

use super::*;
use crate::db::mcp_calls;
use crate::services::activity::{Change, Domain};
use crate::services::ctx::RecordingSink;
use crate::services::mcp::access::ToolMeta;
use crate::services::mcp::approval::{self as approvals, ApprovalSummary};
use crate::services::ops_lock::actor_label;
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

/// Records a change as the calling app, as an action function would.
fn records(call: &tools::Call<'_>) -> Result<Value, AppError> {
    call.ctx.record_activity(Change::new(
        call.actor.clone(),
        Domain::Services,
        "restart",
        "nginx",
    ));
    Ok(json!({ "restarted": "nginx" }))
}

/// Finds MySQL in the middle of the user's Stop.
fn busy(_call: &tools::Call<'_>) -> Result<Value, AppError> {
    Err(AppError::ServiceBusy {
        resource: "MySQL".to_string(),
        operation: "stop".to_string(),
        by: actor_label(&Actor::Ui),
        since: 3,
    })
}

fn schema() -> Value {
    json!({ "type": "object" })
}

/// One tool of each kind, plus some that misbehave or record.
static TEST_TOOLS: &[ToolDef] = &[
    ToolDef {
        name: "test_read",
        title: "read",
        description: "reads",
        meta: ToolMeta::read(),
        job: JobKind::Quick,
        input_schema: schema,
        run: echo,
        summary: None,
    },
    ToolDef {
        name: "test_manage",
        title: "manage",
        description: "manages",
        meta: ToolMeta::manage(),
        job: JobKind::Quick,
        input_schema: schema,
        run: echo,
        summary: None,
    },
    ToolDef {
        name: "test_destructive",
        title: "destructive",
        description: "destroys",
        meta: ToolMeta::destructive(),
        job: JobKind::Quick,
        input_schema: schema,
        run: echo,
        summary: None,
    },
    ToolDef {
        name: "test_fails",
        title: "fails",
        description: "fails",
        meta: ToolMeta::read(),
        job: JobKind::Quick,
        input_schema: schema,
        run: fails,
        summary: None,
    },
    ToolDef {
        name: "test_leaks",
        title: "leaks",
        description: "returns secrets",
        meta: ToolMeta::read(),
        job: JobKind::Quick,
        input_schema: schema,
        run: leaks,
        summary: None,
    },
    ToolDef {
        name: "test_records",
        title: "records",
        description: "records a change",
        meta: ToolMeta::read(),
        job: JobKind::Quick,
        input_schema: schema,
        run: records,
        summary: None,
    },
    ToolDef {
        name: "test_busy",
        title: "busy",
        description: "finds MySQL busy",
        meta: ToolMeta::read(),
        job: JobKind::Quick,
        input_schema: schema,
        run: busy,
        summary: None,
    },
];

/// A client that counts the tool-list changes it hears about.
#[derive(Clone)]
struct Client {
    name: &'static str,
    version: ProtocolVersion,
    list_changes: Arc<AtomicUsize>,
    progress_seen: Arc<AtomicUsize>,
    resource_updates: Arc<AtomicUsize>,
    /// The workspace folders it says it has (as `file://` URIs); none means
    /// it doesn't offer roots at all.
    roots: &'static [&'static str],
    /// How it answers an approval form, if it can show one.
    elicit: Elicit,
    elicitations: Arc<AtomicUsize>,
    last_question: Arc<Mutex<Option<String>>>,
}

/// How a test client answers an approval form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Elicit {
    /// It can't show one (no elicitation capability).
    Unsupported,
    /// The user ticks Allow and accepts.
    Approve,
    /// The user declines.
    Decline,
    /// The user accepts without ticking Allow.
    Unticked,
    /// Says it can, then fails to.
    Fails,
}

impl ClientHandler for Client {
    fn get_info(&self) -> ClientConfig {
        let mut info = ClientConfig::default();
        info.client_info = Implementation::new(self.name, "1.0");
        info.protocol_version = self.version.clone();
        if !self.roots.is_empty() {
            info.capabilities.roots = Some(RootsCapabilities::default());
        }
        if self.elicit != Elicit::Unsupported {
            let mut elicitation = ElicitationCapability::default();
            elicitation.form = Some(FormElicitationCapability::default());
            info.capabilities.elicitation = Some(elicitation);
        }
        info
    }

    async fn create_elicitation(
        &self,
        request: ElicitRequestParams,
        _context: ClientRequestContext<RoleClient>,
    ) -> Result<ElicitResult, ErrorData> {
        self.elicitations.fetch_add(1, Ordering::SeqCst);
        if let ElicitRequestParams::FormElicitationParams { message, .. } = &request {
            *lock(&self.last_question) = Some(message.clone());
        }
        match self.elicit {
            Elicit::Approve => Ok(ElicitResult::new(ElicitationAction::Accept)
                .with_content(json!({ "approve": true }))),
            Elicit::Unticked => Ok(ElicitResult::new(ElicitationAction::Accept)
                .with_content(json!({ "approve": false }))),
            Elicit::Decline => Ok(ElicitResult::new(ElicitationAction::Decline)),
            Elicit::Fails | Elicit::Unsupported => {
                Err(ErrorData::internal_error("no form here", None))
            }
        }
    }

    #[allow(deprecated)]
    async fn list_roots(
        &self,
        _context: ClientRequestContext<RoleClient>,
    ) -> Result<ListRootsResult, ErrorData> {
        Ok(ListRootsResult::new(
            self.roots
                .iter()
                .map(|uri| rmcp::model::Root::new(*uri))
                .collect(),
        ))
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

    async fn on_resource_updated(
        &self,
        params: ResourceUpdatedNotificationParam,
        _context: NotificationContext<RoleClient>,
    ) {
        assert_eq!(params.uri, STATUS_URI);
        self.resource_updates.fetch_add(1, Ordering::SeqCst);
    }
}

struct Rig {
    ctx: Ctx,
    client: RunningService<RoleClient, Client>,
    list_changes: Arc<AtomicUsize>,
    progress_seen: Arc<AtomicUsize>,
    resource_updates: Arc<AtomicUsize>,
    elicitations: Arc<AtomicUsize>,
    last_question: Arc<Mutex<Option<String>>>,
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
    connect(ctx, Jobs::new(), tools, "Claude Code", mode, version).await
}

/// A session of `name` with `tools`, on a server sharing `ctx` and `jobs`:
/// a second one is another AI app on the same Rezure.
async fn connect(
    ctx: Ctx,
    jobs: Jobs,
    tools: &'static [ToolDef],
    name: &'static str,
    mode: ClientLifecycleMode,
    version: ProtocolVersion,
) -> Rig {
    connect_with_roots(ctx, jobs, tools, name, mode, version, &[]).await
}

/// [`connect`], for a client with workspace folders.
async fn connect_with_roots(
    ctx: Ctx,
    jobs: Jobs,
    tools: &'static [ToolDef],
    name: &'static str,
    mode: ClientLifecycleMode,
    version: ProtocolVersion,
    roots: &'static [&'static str],
) -> Rig {
    connect_as(
        ctx,
        jobs,
        tools,
        Setup {
            name,
            mode,
            version,
            roots,
            elicit: Elicit::Unsupported,
            approval_wait: Duration::from_millis(300),
        },
    )
    .await
}

/// Who connects, and how the server treats it.
struct Setup {
    name: &'static str,
    mode: ClientLifecycleMode,
    version: ProtocolVersion,
    roots: &'static [&'static str],
    elicit: Elicit,
    approval_wait: Duration,
}

async fn connect_as(ctx: Ctx, jobs: Jobs, tools: &'static [ToolDef], setup: Setup) -> Rig {
    let Setup {
        name,
        mode,
        version,
        roots,
        elicit,
        approval_wait,
    } = setup;
    let (server_side, client_side) = tokio::io::duplex(64 * 1024);
    let mut server = RezureServer::with_tools(ctx.clone(), jobs.clone(), tools);
    // Short waits, so a test sees a call outlast its wait in well under a
    // second.
    server.waits = Waits {
        plain: Duration::from_millis(300),
        with_progress: Duration::from_millis(1500),
    };
    server.status_window = Duration::from_millis(50);
    server.approval_wait = approval_wait;
    let server = tokio::spawn(serve_with(server, server_side, CancellationToken::new()));
    let list_changes = Arc::new(AtomicUsize::new(0));
    let progress_seen = Arc::new(AtomicUsize::new(0));
    let resource_updates = Arc::new(AtomicUsize::new(0));
    let elicitations = Arc::new(AtomicUsize::new(0));
    let last_question = Arc::new(Mutex::new(None));
    let client = Client {
        name,
        version,
        list_changes: list_changes.clone(),
        progress_seen: progress_seen.clone(),
        resource_updates: resource_updates.clone(),
        roots,
        elicit,
        elicitations: elicitations.clone(),
        last_question: last_question.clone(),
    }
    .serve_with_lifecycle(client_side, mode)
    .await
    .expect("the client connects");
    Rig {
        ctx,
        client,
        list_changes,
        progress_seen,
        resource_updates,
        elicitations,
        last_question,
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
        [
            "test_busy",
            "test_fails",
            "test_leaks",
            "test_read",
            "test_records"
        ]
    );

    mcp::set_access(&r.ctx, Level::Manage, Actor::Ui).unwrap();
    assert_eq!(
        r.tool_names().await,
        [
            "test_busy",
            "test_destructive",
            "test_fails",
            "test_leaks",
            "test_manage",
            "test_read",
            "test_records"
        ]
    );
}

#[tokio::test]
async fn a_tool_above_the_level_is_refused_when_called_anyway() {
    let r = rig(Level::ReadOnly).await;

    let result = r.call("test_manage", json!({})).await;

    assert_eq!(result.is_error, Some(true));
    let message = text_of(&result);
    assert!(message.contains("Auto (safe)"), "{message}");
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
    // No form in this client, and no one at Rezure's dialog.
    assert_eq!(r.history()[0].approval, "timed_out");
    assert!(r.ctx.mcp.approvals.pending().is_empty());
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
    let status: Value = serde_json::from_str(text).unwrap();
    assert_eq!(status["accessLevel"], "readOnly");
    for field in [
        "services",
        "activeVersions",
        "databaseProfile",
        "runningDevServers",
        "shares",
        "jobs",
    ] {
        assert!(status.get(field).is_some(), "{field} missing from {status}");
    }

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
        summary: None,
    },
    ToolDef {
        name: "test_install",
        title: "install",
        description: "takes a while",
        meta: ToolMeta::manage(),
        job: JobKind::Cancellable,
        input_schema: schema,
        run: installs,
        summary: None,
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
    assert_eq!(
        value,
        json!({ "installed": "8.4.1", "changes": { "items": [] } })
    );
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
        json!({ "installed": "8.4.1", "changes": { "items": [] } })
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
    assert_eq!(done["stoppedBy"], "you, with cancel_job");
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

// --------------------------------------------------------------- changes

/// What others changed since the session's last call rides on the next
/// result, once.
#[tokio::test]
async fn a_result_carries_what_others_changed_once() {
    let r = rig(Level::ReadOnly).await;
    r.ctx
        .record_activity(Change::new(Actor::Ui, Domain::Services, "stop", "mysql"));

    let first = r.call("test_read", json!({})).await;
    let value = first.structured_content.unwrap();
    let items = value["changes"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["by"], "the user, in Rezure");
    assert!(items[0]["text"]
        .as_str()
        .unwrap()
        .starts_with("the user, in Rezure: stop mysql"));
    // The tool's own result is still there.
    assert_eq!(value["actor"]["client"], "Claude Code");

    let second = r.call("test_read", json!({})).await;
    assert!(no_changes(&second.structured_content.unwrap()));
}

/// `changes` is on every result, empty when nothing changed, so the AI
/// app can tell it's checked each time.
fn no_changes(value: &Value) -> bool {
    value["changes"] == json!({ "items": [] })
}

/// The session set the access level before it connected (the rig does):
/// that's history, not news.
#[tokio::test]
async fn what_happened_before_the_session_is_not_reported() {
    let r = rig(Level::ReadOnly).await;
    assert!(!r.ctx.activity.after(0).is_empty());

    let value = r.call("test_read", json!({})).await.structured_content;

    assert!(no_changes(&value.unwrap()));
}

#[tokio::test]
async fn an_apps_own_changes_are_not_reported_back_to_it() {
    let r = rig(Level::ReadOnly).await;

    let first = r.call("test_records", json!({})).await;
    let second = r.call("test_read", json!({})).await;

    assert!(no_changes(&first.structured_content.unwrap()));
    assert!(no_changes(&second.structured_content.unwrap()));
}

/// Claude Code restarts nginx; Cursor, on the same Rezure, hears of it.
#[tokio::test]
async fn one_apps_action_shows_in_anothers_changes() {
    let a = rig(Level::ReadOnly).await;
    let b = connect(
        a.ctx.clone(),
        a.jobs.clone(),
        TEST_TOOLS,
        "Cursor",
        ClientLifecycleMode::Initialize,
        ProtocolVersion::V_2025_11_25,
    )
    .await;

    a.call("test_records", json!({})).await;
    let value = b
        .call("test_read", json!({}))
        .await
        .structured_content
        .unwrap();

    let item = &value["changes"]["items"][0];
    assert_eq!(item["by"], "Claude Code (another AI app, over MCP)");
    assert_eq!(item["action"], "restart");
    assert_eq!(item["target"], "nginx");
}

#[tokio::test]
async fn a_failed_call_carries_the_changes_as_text() {
    let r = rig(Level::ReadOnly).await;
    r.ctx.record_activity(Change::new(
        Actor::Supervisor,
        Domain::Services,
        "restart",
        "php",
    ));

    let result = r.call("test_fails", json!({})).await;

    assert_eq!(result.is_error, Some(true));
    let text = text_of(&result);
    assert!(
        text.contains("Changed since your last call, by others:"),
        "{text}"
    );
    assert!(text.contains("Rezure's supervisor"), "{text}");
}

#[tokio::test]
async fn more_than_twenty_changes_are_trimmed_and_counted() {
    let r = rig(Level::ReadOnly).await;
    for i in 0..25 {
        r.ctx.record_activity(Change::new(
            Actor::Ui,
            Domain::Services,
            "start",
            format!("service-{i}"),
        ));
    }

    let value = r
        .call("test_read", json!({}))
        .await
        .structured_content
        .unwrap();

    assert_eq!(value["changes"]["items"].as_array().unwrap().len(), 20);
    assert_eq!(value["changes"]["items"][0]["target"], "service-5");
    assert!(value["changes"]["earlier"]
        .as_str()
        .unwrap()
        .starts_with("5 earlier changes not listed"));
}

#[tokio::test]
async fn a_busy_service_says_who_has_it_in_words_for_the_ai() {
    let r = rig(Level::ReadOnly).await;

    let result = r.call("test_busy", json!({})).await;

    assert_eq!(result.is_error, Some(true));
    assert_eq!(
        text_of(&result),
        "MySQL is being stopped by the user, in Rezure (for 3s). Nothing was changed. Wait \
         for it to finish, or ask the user."
    );
}

// ---------------------------------------------------------------- status

#[tokio::test]
async fn a_subscriber_hears_when_the_status_changes() {
    let r = rig(Level::ReadOnly).await;
    let change = || Change::new(Actor::Ui, Domain::Services, "start", "nginx");

    // Not subscribed yet: nothing.
    r.ctx.record_activity(change());
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(r.resource_updates.load(Ordering::SeqCst), 0);

    #[allow(deprecated)]
    r.client
        .subscribe(SubscribeRequestParams::new(STATUS_URI))
        .await
        .unwrap();
    for _ in 0..3 {
        r.ctx.record_activity(change());
    }
    assert!(eventually(|| r.resource_updates.load(Ordering::SeqCst) == 1).await);
    // The burst was one update.
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(r.resource_updates.load(Ordering::SeqCst), 1);

    // A change the status doesn't show sends nothing.
    r.ctx.record_activity(Change::new(
        Actor::Ui,
        Domain::Connections,
        "save",
        "staging",
    ));
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(r.resource_updates.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn only_the_status_can_be_subscribed_to() {
    let r = rig(Level::ReadOnly).await;

    #[allow(deprecated)]
    let refused = r
        .client
        .subscribe(SubscribeRequestParams::new(GUIDE_URI))
        .await;

    assert!(refused.is_err());
}

/// A 2026-07-28 client asks through `subscriptions/listen`, and hears it on
/// that stream.
#[tokio::test]
async fn a_listening_client_hears_when_the_status_changes() {
    let r = rig_with(
        Level::ReadOnly,
        ClientLifecycleMode::Discover {
            preferred_versions: vec![ProtocolVersion::V_2026_07_28],
        },
        ProtocolVersion::V_2026_07_28,
    )
    .await;
    let mut subscription = r
        .client
        .listen(
            SubscriptionFilter::builder()
                .resource_subscription(STATUS_URI)
                .resource_subscription(GUIDE_URI)
                .build(),
        )
        .await
        .unwrap();
    // Only the status is taken.
    assert_eq!(
        subscription.acknowledged().resource_subscriptions,
        Some(vec![STATUS_URI.to_string()])
    );

    r.ctx
        .record_activity(Change::new(Actor::Ui, Domain::Services, "stop", "mysql"));

    let heard = tokio::time::timeout(Duration::from_secs(2), subscription.next())
        .await
        .expect("an update in time")
        .unwrap();
    let Some(ServerNotification::ResourceUpdatedNotification(updated)) = heard else {
        panic!("expected resources/updated, got {heard:?}");
    };
    assert_eq!(updated.params.uri, STATUS_URI);
}

// ----------------------------------------------------------------- roots

/// What the server handed the tool as the workspace folders.
fn shows_roots(call: &tools::Call<'_>) -> Result<Value, AppError> {
    Ok(json!({ "roots": call.roots }))
}

fn project_schema() -> Value {
    json!({ "type": "object", "properties": { "project": { "type": "string" } } })
}

static ROOT_TOOLS: &[ToolDef] = &[
    ToolDef {
        name: "test_project",
        title: "project",
        description: "takes a project",
        meta: ToolMeta::read(),
        job: JobKind::Quick,
        input_schema: project_schema,
        run: shows_roots,
        summary: None,
    },
    ToolDef {
        name: "test_read",
        title: "read",
        description: "takes no project",
        meta: ToolMeta::read(),
        job: JobKind::Quick,
        input_schema: schema,
        run: shows_roots,
        summary: None,
    },
];

async fn roots_rig(roots: &'static [&'static str]) -> Rig {
    let (ctx, _) = Ctx::for_test(ServiceManager::new(Vec::new()));
    mcp::set_access(&ctx, Level::ReadOnly, Actor::Ui).unwrap();
    connect_with_roots(
        ctx,
        Jobs::new(),
        ROOT_TOOLS,
        "VS Code",
        ClientLifecycleMode::Initialize,
        ProtocolVersion::V_2025_11_25,
        roots,
    )
    .await
}

/// A tool that takes a `project`, called without one: the server asks the
/// app for its roots and hands the tool the folders.
#[tokio::test]
async fn a_left_out_project_brings_the_apps_workspace_folders() {
    let r = roots_rig(&[
        "file:///C:/Rezure/www/shop",
        "https://example.com/not-a-folder",
    ])
    .await;

    let value = r
        .call("test_project", json!({}))
        .await
        .structured_content
        .unwrap();

    assert_eq!(value["roots"], json!([r"C:\Rezure\www\shop"]));
}

#[tokio::test]
async fn roots_are_only_asked_for_when_they_could_help() {
    let r = roots_rig(&["file:///C:/Rezure/www/shop"]).await;

    let given = r
        .call("test_project", json!({ "project": "blog" }))
        .await
        .structured_content
        .unwrap();
    let no_project = r
        .call("test_read", json!({}))
        .await
        .structured_content
        .unwrap();

    assert_eq!(given["roots"], json!([]));
    assert_eq!(no_project["roots"], json!([]));
}

/// An app that doesn't offer roots isn't asked: the tool gets none and
/// asks for `project` itself.
#[tokio::test]
async fn an_app_without_roots_is_not_asked() {
    let r = roots_rig(&[]).await;

    let value = r
        .call("test_project", json!({}))
        .await
        .structured_content
        .unwrap();

    assert_eq!(value["roots"], json!([]));
}

// -------------------------------------------------------------- approval

fn drop_summary(_call: &tools::Call<'_>) -> Result<ApprovalSummary, AppError> {
    Ok(ApprovalSummary {
        action: "Drop database shop_dev".to_string(),
        impact: Some("124 MB in 38 tables, gone for good".to_string()),
    })
}

fn missing_summary(_call: &tools::Call<'_>) -> Result<ApprovalSummary, AppError> {
    Err(AppError::DatabaseQueryFailed(
        "there's no database called nope".to_string(),
    ))
}

static APPROVAL_TOOLS: &[ToolDef] = &[
    ToolDef {
        name: "test_drop",
        title: "drop",
        description: "drops a database",
        meta: ToolMeta::destructive(),
        job: JobKind::Quick,
        input_schema: schema,
        run: echo,
        summary: Some(drop_summary),
    },
    ToolDef {
        name: "test_drop_missing",
        title: "drop missing",
        description: "drops a database that isn't there",
        meta: ToolMeta::destructive(),
        job: JobKind::Quick,
        input_schema: schema,
        run: echo,
        summary: Some(missing_summary),
    },
];

/// A server at `level` with [`APPROVAL_TOOLS`] and a client that answers
/// forms as `elicit` says, on MCP 2025-11-25 (`initialize`) or, with
/// `latest`, 2026-07-28. The sink shows what the window was sent.
async fn approval_rig(
    level: Level,
    elicit: Elicit,
    latest: bool,
    approval_wait: Duration,
) -> (Rig, Arc<RecordingSink>) {
    let (ctx, sink) = Ctx::for_test(ServiceManager::new(Vec::new()));
    mcp::set_access(&ctx, level, Actor::Ui).unwrap();
    let (mode, version) = if latest {
        (
            ClientLifecycleMode::Discover {
                preferred_versions: vec![ProtocolVersion::V_2026_07_28],
            },
            ProtocolVersion::V_2026_07_28,
        )
    } else {
        (
            ClientLifecycleMode::Initialize,
            ProtocolVersion::V_2025_11_25,
        )
    };
    let rig = connect_as(
        ctx,
        Jobs::new(),
        APPROVAL_TOOLS,
        Setup {
            name: "Claude Code",
            mode,
            version,
            roots: &[],
            elicit,
            approval_wait,
        },
    )
    .await;
    (rig, sink)
}

const LONG: Duration = Duration::from_secs(5);

/// Answers the first question Rezure's dialog shows, as the user would.
fn answer_dialog(ctx: &Ctx, allow: bool) -> tokio::task::JoinHandle<approvals::Request> {
    let ctx = ctx.clone();
    tokio::spawn(async move {
        for _ in 0..500 {
            if let Some(request) = ctx.mcp.approvals.pending().into_iter().next() {
                approvals::respond(&ctx, &request.id, allow, Actor::Ui).unwrap();
                return request;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("no question reached Rezure's dialog");
    })
}

fn events_named(sink: &RecordingSink, name: &str) -> Vec<Value> {
    sink.emitted()
        .into_iter()
        .filter(|(event, _)| event == name)
        .map(|(_, payload)| payload)
        .collect()
}

#[tokio::test]
async fn an_app_with_a_form_asks_the_user_there_and_runs_on_their_yes() {
    let (r, _) = approval_rig(Level::Manage, Elicit::Approve, false, LONG).await;

    let result = r.call("test_drop", json!({ "database": "shop_dev" })).await;

    assert_eq!(result.is_error, Some(false), "{}", text_of(&result));
    assert_eq!(
        result.structured_content.unwrap()["args"]["database"],
        "shop_dev"
    );
    assert_eq!(r.elicitations.load(Ordering::SeqCst), 1);
    let question = lock(&r.last_question).clone().unwrap();
    assert!(
        question.starts_with(
            "Claude Code wants to: Drop database shop_dev\n124 MB in 38 tables, gone for good"
        ),
        "{question}"
    );
    assert_eq!(r.history()[0].approval, "approved");
}

#[tokio::test]
async fn a_declined_or_unticked_form_runs_nothing() {
    for elicit in [Elicit::Decline, Elicit::Unticked] {
        let (r, _) = approval_rig(Level::Manage, elicit, false, LONG).await;

        let result = r.call("test_drop", json!({})).await;

        assert_eq!(result.is_error, Some(true), "{elicit:?}");
        let text = text_of(&result);
        assert!(
            text.starts_with("The user declined: Drop database shop_dev. Nothing was changed."),
            "{text}"
        );
        assert_eq!(r.history()[0].approval, "denied");
    }
}

/// No form in the app: Rezure's own dialog asks, its window brought
/// forward, and the call runs on the user's Allow.
#[tokio::test]
async fn without_a_form_rezures_dialog_asks() {
    let (r, sink) = approval_rig(Level::Manage, Elicit::Unsupported, false, LONG).await;
    let user = answer_dialog(&r.ctx, true);

    let result = r.call("test_drop", json!({})).await;

    assert_eq!(result.is_error, Some(false), "{}", text_of(&result));
    let asked = user.await.unwrap();
    assert_eq!(asked.client, "Claude Code");
    assert_eq!(asked.tool, "test_drop");
    assert_eq!(asked.action, "Drop database shop_dev");
    assert_eq!(
        asked.impact.as_deref(),
        Some("124 MB in 38 tables, gone for good")
    );
    assert_eq!(events_named(&sink, approvals::ASK_EVENT).len(), 1);
    assert_eq!(
        events_named(&sink, approvals::SETTLED_EVENT),
        [json!({ "id": asked.id, "outcome": "allowed" })]
    );
    assert!(r.ctx.mcp.approvals.pending().is_empty());
    assert_eq!(r.history()[0].approval, "approved");
}

#[tokio::test]
async fn deny_in_rezures_dialog_runs_nothing() {
    let (r, _) = approval_rig(Level::Manage, Elicit::Unsupported, false, LONG).await;
    let user = answer_dialog(&r.ctx, false);

    let result = r.call("test_drop", json!({})).await;

    user.await.unwrap();
    assert_eq!(result.is_error, Some(true));
    assert!(text_of(&result).starts_with("The user declined"));
    assert_eq!(r.history()[0].approval, "denied");
}

/// No answer in time is a no, and the question is taken off the window.
#[tokio::test]
async fn an_unanswered_approval_runs_out_and_is_withdrawn() {
    let (r, sink) = approval_rig(
        Level::Manage,
        Elicit::Unsupported,
        false,
        Duration::from_millis(200),
    )
    .await;

    let result = r.call("test_drop", json!({})).await;

    assert_eq!(result.is_error, Some(true));
    let text = text_of(&result);
    assert!(text.starts_with("No one answered the approval"), "{text}");
    assert!(text.contains("Nothing was changed"), "{text}");
    assert!(r.ctx.mcp.approvals.pending().is_empty());
    assert_eq!(
        events_named(&sink, approvals::SETTLED_EVENT)[0]["outcome"],
        "timed_out"
    );
    assert_eq!(r.history()[0].approval, "timed_out");
}

/// An app that claims a form and can't show it: Rezure's dialog asks.
#[tokio::test]
async fn a_form_that_fails_falls_back_to_rezures_dialog() {
    let (r, _) = approval_rig(Level::Manage, Elicit::Fails, false, LONG).await;
    let user = answer_dialog(&r.ctx, true);

    let result = r.call("test_drop", json!({})).await;

    user.await.unwrap();
    assert_eq!(result.is_error, Some(false), "{}", text_of(&result));
    assert_eq!(r.elicitations.load(Ordering::SeqCst), 1);
}

/// MCP 2026-07-28: the form goes back as the call's answer, the app asks
/// the user and calls again with it (rmcp's client drives both rounds).
#[tokio::test]
async fn a_2026_app_is_asked_through_input_required() {
    let (r, _) = approval_rig(Level::Manage, Elicit::Approve, true, LONG).await;

    let result = r.call("test_drop", json!({ "database": "shop_dev" })).await;

    assert_eq!(result.is_error, Some(false), "{}", text_of(&result));
    assert_eq!(r.elicitations.load(Ordering::SeqCst), 1);
    // One call in the history: the round that only asked isn't one.
    let history = r.history();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].approval, "approved");

    let (r, _) = approval_rig(Level::Manage, Elicit::Decline, true, LONG).await;
    let result = r.call("test_drop", json!({})).await;
    assert_eq!(result.is_error, Some(true));
    assert_eq!(r.history()[0].approval, "denied");
}

/// A `requestState` Rezure never issued approves nothing, whatever answer
/// comes with it.
#[tokio::test]
async fn a_forged_request_state_approves_nothing() {
    let (r, _) = approval_rig(Level::Manage, Elicit::Approve, true, LONG).await;
    let mut answers = InputResponses::new();
    answers.insert(
        "approval".to_string(),
        json!({ "action": "accept", "content": { "approve": true } }),
    );
    let request = CallToolRequestParams::new("test_drop")
        .with_input_responses(answers)
        .with_request_state("forged");

    let response = r.client.call_tool_once(request).await.unwrap();

    let CallToolResponse::Complete(result) = response else {
        panic!("expected a final answer, got {response:?}");
    };
    assert_eq!(result.is_error, Some(true));
    assert!(text_of(&result).contains("unknown"), "{}", text_of(&result));
    assert_eq!(r.elicitations.load(Ordering::SeqCst), 0);
    assert_eq!(r.history()[0].approval, "denied");
}

/// Read-only refuses a destructive tool outright, approval or not; Full
/// access runs it without asking.
#[tokio::test]
async fn read_only_never_asks_and_full_access_never_needs_to() {
    let (r, _) = approval_rig(Level::ReadOnly, Elicit::Approve, false, LONG).await;
    let result = r.call("test_drop", json!({})).await;
    assert_eq!(result.is_error, Some(true));
    assert!(
        text_of(&result).contains("Auto (safe)"),
        "{}",
        text_of(&result)
    );
    assert_eq!(r.elicitations.load(Ordering::SeqCst), 0);
    assert!(r.ctx.mcp.approvals.pending().is_empty());

    let (r, _) = approval_rig(Level::Full, Elicit::Approve, false, LONG).await;
    let result = r.call("test_drop", json!({})).await;
    assert_eq!(result.is_error, Some(false));
    assert_eq!(r.elicitations.load(Ordering::SeqCst), 0);
    assert_eq!(r.history()[0].approval, "not_needed");
}

/// No argument an AI app can send stands in for the user's answer.
#[tokio::test]
async fn a_confirm_argument_from_the_ai_is_ignored() {
    let (r, _) = approval_rig(Level::Manage, Elicit::Decline, false, LONG).await;

    let result = r
        .call(
            "test_drop",
            json!({ "confirm": true, "force": true, "approved": true }),
        )
        .await;

    assert_eq!(r.elicitations.load(Ordering::SeqCst), 1);
    assert_eq!(result.is_error, Some(true));
    assert_eq!(r.history()[0].approval, "denied");
}

/// A call that couldn't do anything anyway (the database isn't there) is
/// told so without bothering the user.
#[tokio::test]
async fn nothing_to_approve_asks_no_one() {
    let (r, _) = approval_rig(Level::Manage, Elicit::Approve, false, LONG).await;

    let result = r
        .call("test_drop_missing", json!({ "database": "nope" }))
        .await;

    assert_eq!(result.is_error, Some(true));
    assert!(text_of(&result).contains("no database called nope"));
    assert_eq!(r.elicitations.load(Ordering::SeqCst), 0);
    assert_eq!(r.history()[0].approval, "not_needed");
}

// --------------------------------------------------------------- prompts

impl Rig {
    async fn prompt_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .client
            .list_prompts(None)
            .await
            .unwrap()
            .prompts
            .into_iter()
            .map(|prompt| prompt.name)
            .collect();
        names.sort();
        names
    }
}

#[tokio::test]
async fn the_prompt_list_follows_the_level() {
    let r = rig(Level::ReadOnly).await;
    let read_only = r.prompt_names().await;
    assert_eq!(
        read_only,
        [
            "configure-env",
            "diagnose-project",
            "explain-setup",
            "health-check",
            "troubleshoot"
        ]
    );

    mcp::set_access(&r.ctx, Level::Manage, Actor::Ui).unwrap();
    let manage = r.prompt_names().await;
    assert_eq!(manage.len(), 12);
    assert!(manage.contains(&"reset-database".to_string()));
    assert!(!manage.contains(&"backup-database".to_string()));

    mcp::set_access(&r.ctx, Level::Full, Actor::Ui).unwrap();
    assert_eq!(r.prompt_names().await.len(), 13);
}

#[tokio::test]
async fn a_prompt_comes_back_as_its_workflow_for_the_level() {
    let r = rig(Level::ReadOnly).await;
    let Value::Object(args) = json!({ "symptom": "502 on shop.test" }) else {
        unreachable!()
    };

    let prompt = r
        .client
        .get_prompt(PromptRequest::new("troubleshoot").with_arguments(args))
        .await
        .unwrap();

    assert_eq!(prompt.messages.len(), 1);
    let ContentBlock::Text(text) = &prompt.messages[0].content else {
        panic!("a text message");
    };
    assert!(
        text.text.contains("- symptom: 502 on shop.test"),
        "{}",
        text.text
    );
    assert!(text.text.contains("`get_status`"), "{}", text.text);
    // Read-only: no fixes offered.
    assert!(!text.text.contains("restart_service"), "{}", text.text);
}

#[tokio::test]
async fn a_prompt_above_the_level_or_missing_an_argument_is_refused() {
    let r = rig(Level::ReadOnly).await;
    let err = r
        .client
        .get_prompt(PromptRequest::new("reset-database"))
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("no prompt reset-database"), "{err}");

    mcp::set_access(&r.ctx, Level::Full, Actor::Ui).unwrap();
    let err = r
        .client
        .get_prompt(PromptRequest::new("backup-database"))
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("database"), "{err}");
}

#[tokio::test]
async fn prompt_arguments_complete() {
    let r = rig(Level::Manage).await;

    let ports = r
        .client
        .complete_prompt_argument("fix-port-conflict", "port", "4", None)
        .await
        .unwrap();
    assert_eq!(ports.values, ["443"]);

    let frameworks = r
        .client
        .complete_prompt_argument("new-project", "framework", "lara", None)
        .await
        .unwrap();
    assert!(frameworks.values.contains(&"laravel".to_string()));

    // An argument with nothing to complete, and a prompt above the level.
    let none = r
        .client
        .complete_prompt_argument("new-project", "name", "", None)
        .await
        .unwrap();
    assert!(none.values.is_empty());
    let above = r
        .client
        .complete_prompt_argument("backup-database", "database", "", None)
        .await
        .unwrap();
    assert!(above.values.is_empty());
}

// -------------------------------------------------------------- sessions

/// Settings → MCP lists the app while it's connected, by name, and drops
/// it when the connection ends.
#[tokio::test]
async fn a_connected_app_is_listed_by_name_until_it_leaves() {
    let r = rig(Level::ReadOnly).await;

    assert!(
        eventually(|| {
            r.ctx
                .mcp
                .sessions
                .list()
                .first()
                .is_some_and(|session| session.client.as_deref() == Some("Claude Code"))
        })
        .await
    );

    let Rig { ctx, client, .. } = r;
    client.cancel().await.unwrap();
    assert!(eventually(|| ctx.mcp.sessions.list().is_empty()).await);
}
