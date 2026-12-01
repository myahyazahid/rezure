//! The MCP protocol side: one [`RezureServer`] per connection, built on
//! `rmcp` (TahapMCP-01), serving whatever stream it's handed — a named pipe
//! from `pipe` in the app, an in-memory duplex in a test.
//!
//! Everything that must hold for every tool happens here, once:
//!
//! - the access level decides what's listed and what may be called
//!   ([`access::check`]), read from the [`Signal`](super::Signal) on every
//!   request, so a change applies at once;
//! - a call runs its tool off the async runtime, as `Actor::Mcp` with the
//!   app's name;
//! - every result, error and resource goes through [`redact`];
//! - every call is written to the history ([`audit`]);
//! - a tool that fails answers with `isError: true` and the error's message,
//!   never by dropping the connection.
//!
//! Both kinds of client are served: the ones that open with `initialize`
//! (MCP up to 2025-11-25) and the ones that send their version and name with
//! each request (2026-07-28). `rmcp` handles the wire; [`client_name`] and
//! [`listen`](RezureServer::listen) are where the difference shows here.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    InitializeRequestParams, InitializeResult, ListPromptsResult, ListResourcesResult,
    ListToolsResult, PaginatedRequestParams, ProgressNotificationParam, ProgressToken,
    ReadResourceRequestParams, ReadResourceResponse, ReadResourceResult, RequestParamsMeta,
    Resource, ResourceContents, ServerCapabilities, ServerConfig, SubscriptionFilter, Tool,
    ToolAnnotations,
};
use rmcp::service::{serve_server_with_ct, RequestContext, SubscriptionContext};
use rmcp::transport::IntoTransport;
use rmcp::{ErrorData, Peer, RoleServer, ServerHandler};
use serde_json::{json, Map, Value};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use super::access::{self, Decision, Level};
use super::audit::{self, Approval};
use super::jobs::{JobKind, Jobs};
use super::redact;
use super::tools::{self, ToolDef};
use crate::services::activity::Actor;
use crate::services::agent_docs;
use crate::services::ctx::Ctx;
use crate::services::progress::Status;
use crate::utils::error::AppError;
use crate::utils::sync::lock;

/// The name AI apps know the server by.
pub const SERVER_NAME: &str = "rezure";

/// What every AI app is told on connecting — short, the details are in the
/// guide resource. Kept in Markdown beside `how-rezure-works.md`.
const INSTRUCTIONS: &str = include_str!("../../../agent-docs/mcp-instructions.md");

/// The guide: how Rezure is laid out, its folders, its rules.
pub const GUIDE_URI: &str = "rezure://guide";
/// `AGENTS.md` as it stands: this machine's PHP, database and projects.
pub const MACHINE_URI: &str = "rezure://machine";
/// What's running right now.
pub const STATUS_URI: &str = "rezure://status";

/// What a client that never said its name is called in the history and in
/// what Rezure shows.
const UNNAMED_CLIENT: &str = "an MCP client";

/// One connection's own state.
struct Session {
    /// Tells this connection's calls apart from another session of the same
    /// app in the history.
    id: String,
    /// The app's name from `initialize`, for a client that sends it once.
    client: Mutex<Option<String>>,
}

/// The MCP server for one connection. Cheap to clone: `rmcp` clones it per
/// request, and every clone is the same session.
#[derive(Clone)]
pub struct RezureServer {
    ctx: Ctx,
    session: Arc<Session>,
    /// What it offers: [`tools::REGISTRY`], or a test's own.
    tools: &'static [ToolDef],
    /// The server's jobs, shared by every session.
    jobs: Jobs,
    waits: Waits,
}

/// How long a call to a tool that runs as a job waits before answering
/// with the job's id instead of its result.
#[derive(Debug, Clone, Copy)]
struct Waits {
    /// For a client that sent no `progressToken`: short, since it may give
    /// up on a call quickly.
    plain: Duration,
    /// For one that did: longer, sending `notifications/progress` all the
    /// while, but well under the 60 seconds clients commonly allow a call
    /// (and not every client resets that on progress).
    with_progress: Duration,
}

impl Default for Waits {
    fn default() -> Self {
        Self {
            plain: Duration::from_secs(5),
            with_progress: Duration::from_secs(25),
        }
    }
}

/// How often a waiting call looks at its job's progress.
const PROGRESS_POLL: Duration = Duration::from_millis(250);

impl RezureServer {
    pub fn new(ctx: Ctx, jobs: Jobs) -> Self {
        Self::with_tools(ctx, jobs, tools::REGISTRY)
    }

    fn with_tools(ctx: Ctx, jobs: Jobs, tools: &'static [ToolDef]) -> Self {
        Self {
            ctx,
            session: Arc::new(Session {
                id: uuid::Uuid::new_v4().to_string(),
                client: Mutex::new(None),
            }),
            tools,
            jobs,
            waits: Waits::default(),
        }
    }

    fn find(&self, name: &str) -> Option<&'static ToolDef> {
        self.tools.iter().find(|tool| tool.name == name)
    }

    fn level(&self) -> Level {
        self.ctx.mcp.current()
    }

    /// The calling app's name: from this request's own metadata (2026-07-28
    /// clients), else from its `initialize`.
    fn client_name(&self, context: &RequestContext<RoleServer>) -> String {
        client_name(
            context.client_info().map(|info| info.name),
            lock(&self.session.client).clone(),
        )
    }

    /// Runs `name` for `client` at the current level: the access check,
    /// then the tool off the async runtime. `Err` is the message the AI app
    /// reads; redaction happens in the caller.
    async fn run_tool(
        &self,
        name: &str,
        args: Map<String, Value>,
        client: &str,
        progress: Option<Reporter>,
    ) -> (Approval, Result<Value, String>) {
        let level = self.level();
        let Some(tool) = self.find(name) else {
            return (
                Approval::NotNeeded,
                Err(unknown_tool(self.tools, name, level)),
            );
        };
        match access::check(&tool.meta, level) {
            Decision::Deny { needs } => (
                Approval::NotNeeded,
                Err(access::denied_message(tool.name, needs, level)),
            ),
            // The approval flow (MCP elicitation, or Rezure's own dialog)
            // arrives in TahapMCP-09. Until then, nothing that needs one
            // runs: refused, never let through.
            Decision::NeedsApproval => (
                Approval::Denied,
                Err(format!(
                    "{} needs your approval in Rezure for each call at the Manage level, and \
                     this version of Rezure can't ask for it yet. Nothing was changed.",
                    tool.name
                )),
            ),
            Decision::Allow if tool.job == JobKind::Quick => {
                (Approval::NotNeeded, self.execute(tool, args, client).await)
            }
            Decision::Allow => (
                Approval::NotNeeded,
                self.run_job(tool, args, client, progress).await,
            ),
        }
    }

    async fn execute(
        &self,
        tool: &'static ToolDef,
        args: Map<String, Value>,
        client: &str,
    ) -> Result<Value, String> {
        let ctx = self.ctx.clone();
        let jobs = self.jobs.clone();
        let session = self.session.id.clone();
        let actor = Actor::Mcp {
            client: client.to_string(),
        };
        let ran = tokio::task::spawn_blocking(move || {
            (tool.run)(&tools::Call {
                ctx: &ctx,
                actor,
                args: &args,
                session: &session,
                jobs: &jobs,
            })
        })
        .await;
        match ran {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(err)) => Err(err.to_string()),
            Err(err) => Err(format!("{} stopped unexpectedly: {err}", tool.name)),
        }
    }

    /// Runs `tool` as a job: answers with its result if it finishes within
    /// the wait, with its id (and where it's at) if it doesn't. Sends
    /// `notifications/progress` meanwhile when the client asked for them.
    async fn run_job(
        &self,
        tool: &'static ToolDef,
        args: Map<String, Value>,
        client: &str,
        mut progress: Option<Reporter>,
    ) -> Result<Value, String> {
        let actor = Actor::Mcp {
            client: client.to_string(),
        };
        let job = self
            .jobs
            .start(&self.ctx, &self.session.id, tool, args, actor);
        let wait = if progress.is_some() {
            self.waits.with_progress
        } else {
            self.waits.plain
        };
        let deadline = Instant::now() + wait;
        loop {
            if let Some(outcome) = job.outcome() {
                return outcome;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                let view = job.view();
                return Ok(json!({
                    "jobId": view.job_id,
                    "status": view.status,
                    "progress": view.progress,
                    "cancellable": view.cancellable,
                    "note": format!(
                        "{} is still running. Call get_job with this jobId to follow it{}.",
                        tool.name,
                        if view.cancellable { ", or cancel_job to stop it" } else { "" }
                    ),
                }));
            }
            if let Some(reporter) = progress.as_mut() {
                reporter.report(job.progress()).await;
            }
            job.wait(left.min(PROGRESS_POLL)).await;
        }
    }
}

/// Sends `notifications/progress` for one call, when the client sent a
/// `progressToken` with it.
struct Reporter {
    token: ProgressToken,
    peer: Peer<RoleServer>,
    last: Option<Status>,
    sent: u32,
    /// The highest progress sent: what's sent next is never lower.
    high: f64,
}

impl Reporter {
    fn new(token: ProgressToken, peer: Peer<RoleServer>) -> Self {
        Self {
            token,
            peer,
            last: None,
            sent: 0,
            high: 0.0,
        }
    }

    /// Sends `status` if it's new. Progress never goes down: the percent
    /// when it's known, the count of updates otherwise, and never less than
    /// what was sent before (a download at 100% followed by an extraction
    /// with no percent stays at 100).
    async fn report(&mut self, status: Option<Status>) {
        let Some(status) = status else {
            return;
        };
        if self.last.as_ref() == Some(&status) {
            return;
        }
        self.sent += 1;
        let message = match &status.message {
            Some(message) => format!("{}: {message}", status.step),
            None => status.step.clone(),
        };
        let value = status
            .percent
            .map_or(f64::from(self.sent), f64::from)
            .max(self.high);
        self.high = value;
        let param = ProgressNotificationParam::new(self.token.clone(), value);
        let param = if status.percent.is_some() {
            param.with_total(100.0)
        } else {
            param
        };
        let _ = self
            .peer
            .notify_progress(param.with_message(redact::text(&message)))
            .await;
        self.last = Some(status);
    }
}

/// The calling app's name: what the request says, else what `initialize`
/// said, else [`UNNAMED_CLIENT`]. Blank names count as none.
fn client_name(from_request: Option<String>, from_initialize: Option<String>) -> String {
    [from_request, from_initialize]
        .into_iter()
        .flatten()
        .map(|name| name.trim().to_string())
        .find(|name| !name.is_empty())
        .unwrap_or_else(|| UNNAMED_CLIENT.to_string())
}

/// The answer to a tool that doesn't exist, listing the ones that do at
/// `level`.
fn unknown_tool(registry: &[ToolDef], name: &str, level: Level) -> String {
    let available: Vec<&str> = registry
        .iter()
        .filter(|tool| access::visible(&tool.meta, level))
        .map(|tool| tool.name)
        .collect();
    format!(
        "Rezure has no tool called {name}. Available at this access level: {}",
        if available.is_empty() {
            "none".to_string()
        } else {
            available.join(", ")
        }
    )
}

/// A registry entry as MCP lists it.
fn listed(tool: &ToolDef) -> Tool {
    let schema = match (tool.input_schema)() {
        Value::Object(fields) => fields,
        _ => Map::new(),
    };
    let hints = tool.meta.annotations;
    Tool::new(tool.name, tool.description, schema)
        .with_title(tool.title)
        .with_annotations(
            ToolAnnotations::new()
                .read_only(hints.read_only)
                .destructive(hints.destructive)
                .idempotent(hints.idempotent)
                .open_world(hints.open_world),
        )
}

/// A tool's answer, redacted, as MCP carries it. A value that isn't an
/// object is wrapped in one: older clients only take an object as
/// structured content.
fn answer(result: &Result<Value, String>) -> CallToolResult {
    match result {
        Ok(value) => {
            let value = match redact::value(value.clone()) {
                Value::Object(fields) => Value::Object(fields),
                other => json!({ "result": other }),
            };
            CallToolResult::structured(value)
        }
        Err(message) => CallToolResult::error(vec![ContentBlock::text(redact::text(message))]),
    }
}

impl ServerHandler for RezureServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_tool_list_changed()
                .enable_resources()
                .enable_prompts()
                .enable_prompts_list_changed()
                .build(),
        )
        .with_server_info(
            Implementation::new(SERVER_NAME, env!("CARGO_PKG_VERSION")).with_title("Rezure"),
        )
        .with_instructions(INSTRUCTIONS)
    }

    async fn initialize(
        &self,
        request: InitializeRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<InitializeResult, ErrorData> {
        let name = request.client_info.name.clone();
        log::info!(
            "MCP session {} opened by {name} (protocol {})",
            self.session.id,
            request.protocol_version
        );
        *lock(&self.session.client) = Some(name);
        context.peer.set_peer_info(request.clone());
        self.negotiate_initialize(&request)
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let level = self.level();
        Ok(ListToolsResult::with_all_items(
            self.tools
                .iter()
                .filter(|tool| access::visible(&tool.meta, level))
                .map(listed)
                .collect(),
        ))
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.find(name)
            .filter(|tool| access::visible(&tool.meta, self.level()))
            .map(listed)
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let started = SystemTime::now();
        let clock = Instant::now();
        let client = self.client_name(&context);
        let args = request.arguments.clone().unwrap_or_default();
        let args_value = Value::Object(args.clone());

        let progress = request
            .progress_token()
            .or_else(|| context.meta.get_progress_token())
            .map(|token| Reporter::new(token, context.peer.clone()));
        let (approval, result) = self.run_tool(&request.name, args, &client, progress).await;
        let response = answer(&result);

        let message = result.as_ref().err().map(|message| redact::text(message));
        log::info!(
            "MCP {} called {} ({})",
            client,
            request.name,
            if result.is_ok() { "ok" } else { "error" }
        );
        audit::record(
            &self.ctx,
            audit::Call {
                client: &client,
                session: &self.session.id,
                tool: &request.name,
                args: &args_value,
                approval,
                outcome: match &message {
                    Some(message) => Err(message),
                    None => Ok(()),
                },
                started,
                took: clock.elapsed(),
            },
        );
        Ok(response.into())
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        Ok(ListResourcesResult::with_all_items(vec![
            Resource::new(GUIDE_URI, "How Rezure works")
                .with_description(
                    "The guide: what Rezure runs, where its folders are, how PHP, databases \
                     and projects are set up, and the rules for working with it.",
                )
                .with_mime_type("text/markdown"),
            Resource::new(MACHINE_URI, "This machine")
                .with_description(
                    "This machine's Rezure right now: active PHP, database, and every project \
                     with its URL, folder, framework and PHP version (AGENTS.md).",
                )
                .with_mime_type("text/markdown"),
            Resource::new(STATUS_URI, "Status")
                .with_description("Rezure's services and whether each is running.")
                .with_mime_type("application/json"),
        ]))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        let uri = request.uri.clone();
        let ctx = self.ctx.clone();
        let level = self.level();
        let read = tokio::task::spawn_blocking(move || resource_text(&ctx, &uri, level))
            .await
            .map_err(|err| ErrorData::internal_error(err.to_string(), None))?;
        match read {
            Some(Ok(text)) => Ok(ReadResourceResult::new(vec![ResourceContents::text(
                redact::text(&text),
                request.uri,
            )])
            .into()),
            Some(Err(err)) => Err(ErrorData::internal_error(
                redact::text(&err.to_string()),
                None,
            )),
            None => Err(ErrorData::resource_not_found(
                format!(
                    "Rezure has no resource {} - there are {GUIDE_URI}, {MACHINE_URI} and \
                     {STATUS_URI}",
                    request.uri
                ),
                None,
            )),
        }
    }

    async fn list_prompts(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListPromptsResult, ErrorData> {
        // The prompts arrive in TahapMCP-11, filtered by level like tools.
        Ok(ListPromptsResult::default())
    }

    fn accepted_subscription_filter(
        &self,
        requested: &SubscriptionFilter,
    ) -> Option<SubscriptionFilter> {
        Some(requested.supported_by(&self.get_info().capabilities))
    }

    /// A 2026-07-28 client's subscription: told its tool and prompt lists
    /// changed whenever the access level does, until it stops listening.
    /// (Clients that opened with `initialize` hear it from [`follow_level`].)
    async fn listen(&self, context: SubscriptionContext) -> Result<(), ErrorData> {
        let mut levels = self.ctx.mcp.subscribe();
        loop {
            tokio::select! {
                _ = context.cancelled() => return Ok(()),
                changed = levels.changed() => {
                    if changed.is_err() {
                        return Ok(());
                    }
                    let accepted = context.accepted();
                    if accepted.tools_list_changed == Some(true) {
                        let _ = context.sink().notify_tool_list_changed().await;
                    }
                    if accepted.prompts_list_changed == Some(true) {
                        let _ = context.sink().notify_prompt_list_changed().await;
                    }
                }
            }
        }
    }
}

/// A resource's text, or `None` for a URI that isn't one. Blocks: the
/// machine resource scans the projects.
fn resource_text(ctx: &Ctx, uri: &str, level: Level) -> Option<Result<String, AppError>> {
    let version = env!("CARGO_PKG_VERSION");
    match uri {
        GUIDE_URI => Some(agent_docs::guide(version)),
        MACHINE_URI => Some(agent_docs::agents_md(ctx, version)),
        STATUS_URI => Some(Ok(status_json(ctx, level).to_string())),
        _ => None,
    }
}

/// What `rezure://status` holds. The full summary (versions, dev servers,
/// shares, jobs) and its subscription arrive in TahapMCP-07.
fn status_json(ctx: &Ctx, level: Level) -> Value {
    let services: Vec<Value> = ctx
        .services
        .list()
        .into_iter()
        .filter(|service| service.installed)
        .map(|service| {
            json!({
                "id": service.id,
                "name": service.name,
                "status": service.status,
                "port": service.port,
            })
        })
        .collect();
    json!({ "accessLevel": level, "services": services })
}

/// Serves one connection over `transport` until it closes, the level goes
/// to `Off`, or `stop` is cancelled. What `pipe` runs per connection, and
/// what a test runs over an in-memory stream.
pub async fn serve<T, E, A>(ctx: Ctx, jobs: Jobs, transport: T, stop: CancellationToken)
where
    T: IntoTransport<RoleServer, E, A>,
    E: std::error::Error + Send + Sync + 'static,
{
    serve_with(RezureServer::new(ctx, jobs), transport, stop).await;
}

/// [`serve`], for a server already built.
async fn serve_with<T, E, A>(server: RezureServer, transport: T, stop: CancellationToken)
where
    T: IntoTransport<RoleServer, E, A>,
    E: std::error::Error + Send + Sync + 'static,
{
    let levels = server.ctx.mcp.subscribe();
    if *levels.borrow() == Level::Off {
        return;
    }
    let session = server.session.id.clone();
    let running = match serve_server_with_ct(server, transport, stop.clone()).await {
        Ok(running) => running,
        Err(err) => {
            log::warn!("MCP session {session} didn't start: {err}");
            return;
        }
    };
    let follower = tokio::spawn(follow_level(levels, running.peer().clone(), stop));
    let _ = running.waiting().await;
    follower.abort();
    log::info!("MCP session {session} closed");
}

/// Follows the access level for one connection: closes it at `Off`, and on
/// any other change tells a client that opened with `initialize` that its
/// tool and prompt lists changed (2026-07-28 clients hear it through their
/// subscription, see [`RezureServer::listen`]).
async fn follow_level(
    mut levels: watch::Receiver<Level>,
    peer: Peer<RoleServer>,
    stop: CancellationToken,
) {
    while levels.changed().await.is_ok() {
        if *levels.borrow_and_update() == Level::Off {
            stop.cancel();
            return;
        }
        if peer.peer_info().is_some() {
            let _ = peer.notify_tool_list_changed().await;
            let _ = peer.notify_prompt_list_changed().await;
        }
    }
}

#[cfg(test)]
mod tests;
