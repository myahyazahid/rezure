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
//! - every result carries `changes`: what others changed since the
//!   session's previous call ([`changes`], TahapMCP-07);
//! - a destructive tool at the Manage level runs only once the user said
//!   yes to that call ([`approval`], TahapMCP-09);
//! - a tool that fails answers with `isError: true` and the error's message,
//!   never by dropping the connection.
//!
//! `rezure://status` can be subscribed to: a client is told it changed
//! whenever the activity stream records something that changes it.
//!
//! Both kinds of client are served: the ones that open with `initialize`
//! (MCP up to 2025-11-25) and the ones that send their version and name with
//! each request (2026-07-28). `rmcp` handles the wire; [`client_name`] and
//! [`listen`](RezureServer::listen) are where the difference shows here.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, CompleteRequestParams, CompleteResult,
    CompletionInfo, ContentBlock, ElicitRequest, GetPromptRequestParams, GetPromptResponse,
    GetPromptResult, Implementation, InitializeRequestParams, InitializeResult, InputRequest,
    InputRequiredResult, ListPromptsResult, ListResourcesResult, ListToolsResult,
    PaginatedRequestParams, ProgressNotificationParam, ProgressToken, Prompt, PromptArgument,
    PromptMessage, ReadResourceRequestParams, ReadResourceResponse, ReadResourceResult,
    RequestParamsMeta, Resource, ResourceContents, ResourceUpdatedNotificationParam, Role,
    ServerCapabilities, ServerConfig, SubscribeRequestParams, SubscriptionFilter, Tool,
    ToolAnnotations, UnsubscribeRequestParams,
};
use rmcp::service::{
    serve_server_with_ct, ElicitationMode, RequestContext, ServiceError, SubscriptionContext,
};
use rmcp::transport::IntoTransport;
use rmcp::{ErrorData, Peer, RoleServer, ServerHandler};
use serde_json::{json, Map, Value};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use super::access::{self, Decision, Level};
use super::approval::{self, Answer, ApprovalSummary, Redeem};
use super::audit::{self, Approval};
use super::changes::{self, Changes, Cursor, StatusWatch};
use super::jobs::{JobKind, Jobs};
use super::prompts;
use super::redact;
use super::roots;
use super::status;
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
    /// Where it is in the activity stream: what its next result's
    /// `changes` start after.
    seen: Cursor,
    /// Whether it subscribed to `rezure://status` with `resources/subscribe`
    /// (clients that opened with `initialize`).
    status_subscribed: AtomicBool,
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
    /// How long a status update gathers changes before it's sent.
    status_window: Duration,
    /// How long an approval waits for the user.
    approval_wait: Duration,
}

/// The key of the approval form among an MCP 2026-07-28 call's input
/// requests (and of its answer among the retry's input responses).
const APPROVAL_INPUT: &str = "approval";

/// What asking for approval came to.
enum Gate {
    /// The AI app's form asks, and the app calls again with the answer
    /// (MCP 2026-07-28).
    Ask(InputRequiredResult),
    /// Settled: go ahead, or why not (with how it was settled, for the
    /// history).
    Settled(Result<(), (Approval, String)>),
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

/// How long a call waits for the AI app's roots before going on without.
const ROOTS_WAIT: Duration = Duration::from_secs(3);

impl RezureServer {
    pub fn new(ctx: Ctx, jobs: Jobs) -> Self {
        Self::with_tools(ctx, jobs, tools::REGISTRY)
    }

    fn with_tools(ctx: Ctx, jobs: Jobs, tools: &'static [ToolDef]) -> Self {
        Self {
            session: Arc::new(Session {
                id: uuid::Uuid::new_v4().to_string(),
                client: Mutex::new(None),
                seen: Cursor::at_end(&ctx.activity),
                status_subscribed: AtomicBool::new(false),
            }),
            ctx,
            tools,
            jobs,
            waits: Waits::default(),
            status_window: changes::STATUS_WINDOW,
            approval_wait: approval::WAIT,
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
        roots: Vec<String>,
        progress: Option<Reporter>,
        gate: Option<Result<(), (Approval, String)>>,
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
            // Asked in `call_tool` before this; never let through without
            // the user's yes for this very call.
            Decision::NeedsApproval => match gate {
                Some(Ok(())) if tool.job == JobKind::Quick => (
                    Approval::Approved,
                    self.execute(tool, args, client, roots).await,
                ),
                Some(Ok(())) => (
                    Approval::Approved,
                    self.run_job(tool, args, client, roots, progress).await,
                ),
                Some(Err((approval, message))) => (approval, Err(message)),
                None => (
                    Approval::Denied,
                    Err(format!(
                        "{} needs the user's approval for each call at the Auto (safe) level. \
                         Nothing was changed.",
                        tool.name
                    )),
                ),
            },
            Decision::Allow if tool.job == JobKind::Quick => (
                Approval::NotNeeded,
                self.execute(tool, args, client, roots).await,
            ),
            Decision::Allow => (
                Approval::NotNeeded,
                self.run_job(tool, args, client, roots, progress).await,
            ),
        }
    }

    /// Asks the user to approve this call of `tool` with `args`: through
    /// the AI app's form where it has one, else Rezure's own dialog (see
    /// [`approval`]).
    async fn ask_approval(
        &self,
        tool: &'static ToolDef,
        args: &Map<String, Value>,
        client: &str,
        request: &CallToolRequestParams,
        context: &RequestContext<RoleServer>,
    ) -> Gate {
        let summary = match self.summarize(tool, args, client).await {
            Ok(summary) => summary,
            // Nothing to ask about (the database isn't there): told so.
            Err(message) => return Gate::Settled(Err((Approval::NotNeeded, message))),
        };
        let args_value = Value::Object(args.clone());
        let approvals = &self.ctx.mcp.approvals;

        // An MCP 2026-07-28 app calling again with the user's answer.
        if let Some(state) = request.request_state.as_deref() {
            let answer = match approvals.redeem(state, &self.session.id, tool.name, &args_value) {
                Ok(()) => approval::read_answer_value(
                    request
                        .input_responses
                        .as_ref()
                        .and_then(|responses| responses.get(APPROVAL_INPUT)),
                ),
                Err(Redeem::Expired) => Answer::TimedOut,
                Err(Redeem::Unknown) => {
                    return Gate::Settled(Err((
                        Approval::Denied,
                        format!(
                            "That approval for {} is unknown, already used, or for another call. \
                             Nothing was changed. Call the tool again to ask the user.",
                            tool.name
                        ),
                    )))
                }
            };
            return Gate::Settled(self.settle(answer, &summary));
        }

        if context.peer.peer_info().is_none() {
            // MCP 2026-07-28: no requests to the app; the form goes out as
            // this call's answer instead, if the app can show one.
            let form = context
                .client_capabilities()
                .and_then(|capabilities| capabilities.elicitation)
                .is_some_and(|elicitation| elicitation.form.is_some() || elicitation.url.is_none());
            if form {
                let id =
                    approvals.hold(&self.session.id, tool.name, &args_value, self.approval_wait);
                let ask = InputRequest::Elicitation(ElicitRequest::new(approval::elicitation(
                    &summary, client,
                )));
                return Gate::Ask(InputRequiredResult::new(
                    Some(BTreeMap::from([(APPROVAL_INPUT.to_string(), ask)])),
                    Some(id),
                ));
            }
        } else if context
            .peer
            .supported_elicitation_modes()
            .contains(&ElicitationMode::Form)
        {
            let asked = context
                .peer
                .create_elicitation_with_timeout(
                    approval::elicitation(&summary, client),
                    Some(self.approval_wait),
                )
                .await;
            match asked {
                Ok(result) => {
                    return Gate::Settled(self.settle(approval::read_answer(&result), &summary))
                }
                Err(ServiceError::Timeout { .. }) => {
                    return Gate::Settled(self.settle(Answer::TimedOut, &summary))
                }
                Err(err) => log::warn!(
                    "MCP client {client} couldn't show the approval form ({err}); asking in \
                     Rezure instead"
                ),
            }
        }
        let answer = self.ask_in_rezure(tool, &summary, client).await;
        Gate::Settled(self.settle(answer, &summary))
    }

    /// Asks in Rezure's own dialog: the window brought forward with a
    /// notification, the question withdrawn when its time runs out (or the
    /// AI app hangs up).
    async fn ask_in_rezure(
        &self,
        tool: &'static ToolDef,
        summary: &ApprovalSummary,
        client: &str,
    ) -> Answer {
        let request = approval::Request {
            id: uuid::Uuid::new_v4().to_string(),
            client: client.to_string(),
            tool: tool.name.to_string(),
            action: redact::text(&summary.action),
            impact: summary.impact.as_deref().map(redact::text),
            expires_at: approval::expires_in(self.approval_wait),
        };
        let answered = self.ctx.mcp.approvals.open(request.clone());
        let pending = Withdraw {
            ctx: &self.ctx,
            id: &request.id,
        };
        self.ctx.emit(approval::ASK_EVENT, &request);
        self.ctx.ask_attention(
            "Rezure needs your approval",
            &format!("{client} wants to: {}", request.action),
        );
        let answer = match tokio::time::timeout(self.approval_wait, answered).await {
            Ok(Ok(true)) => Answer::Allowed,
            Ok(Ok(false)) | Ok(Err(_)) => Answer::Denied,
            Err(_) => Answer::TimedOut,
        };
        drop(pending);
        answer
    }

    /// What the call reads for an `answer`, and how it's kept in the
    /// history.
    fn settle(&self, answer: Answer, summary: &ApprovalSummary) -> Result<(), (Approval, String)> {
        match answer {
            Answer::Allowed => Ok(()),
            Answer::Denied => Err((
                Approval::Denied,
                format!(
                    "The user declined: {}. Nothing was changed. Don't try it again unless they \
                     ask you to.",
                    summary.action
                ),
            )),
            Answer::TimedOut => Err((
                Approval::TimedOut,
                format!(
                    "No one answered the approval for \"{}\" within {}, so it wasn't done. \
                     Nothing was changed. Ask the user before trying again.",
                    summary.action,
                    in_words(self.approval_wait)
                ),
            )),
        }
    }

    /// What `tool` with `args` would do, from its own summary function, or
    /// its name and arguments for a tool without one.
    async fn summarize(
        &self,
        tool: &'static ToolDef,
        args: &Map<String, Value>,
        client: &str,
    ) -> Result<ApprovalSummary, String> {
        let Some(summary) = tool.summary else {
            return Ok(ApprovalSummary {
                action: format!("{} ({})", tool.title, Value::Object(args.clone())),
                impact: None,
            });
        };
        let ctx = self.ctx.clone();
        let jobs = self.jobs.clone();
        let session = self.session.id.clone();
        let args = args.clone();
        let actor = Actor::Mcp {
            client: client.to_string(),
        };
        let me = actor.clone();
        let read = tokio::task::spawn_blocking(move || {
            summary(&tools::Call {
                ctx: &ctx,
                actor,
                args: &args,
                session: &session,
                jobs: &jobs,
                roots: &[],
            })
        })
        .await;
        match read {
            Ok(Ok(summary)) => Ok(summary),
            Ok(Err(err)) => Err(changes::error_message(&err, &me)),
            Err(err) => Err(format!("{} stopped unexpectedly: {err}", tool.name)),
        }
    }

    async fn execute(
        &self,
        tool: &'static ToolDef,
        args: Map<String, Value>,
        client: &str,
        roots: Vec<String>,
    ) -> Result<Value, String> {
        let ctx = self.ctx.clone();
        let jobs = self.jobs.clone();
        let session = self.session.id.clone();
        let actor = Actor::Mcp {
            client: client.to_string(),
        };
        let me = actor.clone();
        let ran = tokio::task::spawn_blocking(move || {
            (tool.run)(&tools::Call {
                ctx: &ctx,
                actor,
                args: &args,
                session: &session,
                jobs: &jobs,
                roots: &roots,
            })
        })
        .await;
        match ran {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(err)) => Err(changes::error_message(&err, &me)),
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
        roots: Vec<String>,
        mut progress: Option<Reporter>,
    ) -> Result<Value, String> {
        let actor = Actor::Mcp {
            client: client.to_string(),
        };
        let job = self
            .jobs
            .start_with_roots(&self.ctx, &self.session.id, tool, args, actor, roots);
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

/// Withdraws a dialog question when the call asking it is over, however
/// it ended — answered, out of time, or dropped because the AI app hung up
/// — so the window never shows a question no one is waiting on.
struct Withdraw<'a> {
    ctx: &'a Ctx,
    id: &'a str,
}

impl Drop for Withdraw<'_> {
    fn drop(&mut self) {
        // Answered questions are gone already; only an open one is told.
        if self.ctx.mcp.approvals.close(self.id) {
            approval::settled(self.ctx, self.id, Answer::TimedOut);
        }
    }
}

/// "2 minutes", "30 seconds".
fn in_words(wait: Duration) -> String {
    let seconds = wait.as_secs();
    if seconds >= 60 && seconds.is_multiple_of(60) {
        let minutes = seconds / 60;
        format!("{minutes} minute{}", if minutes == 1 { "" } else { "s" })
    } else {
        format!("{} seconds", seconds.max(1))
    }
}

/// The AI app's workspace folders, for a call to a tool that takes a
/// `project` and left it out — asked only of a client that opened with
/// `initialize` and said it has roots (2026-07-28 clients take no requests
/// from the server, and roots are deprecated there). Empty when it can't
/// say, doesn't answer in time, or sends no local folders.
async fn workspace_folders(context: &RequestContext<RoleServer>) -> Vec<String> {
    let Some(info) = context.peer.peer_info() else {
        return Vec::new();
    };
    if info.capabilities.roots.is_none() {
        return Vec::new();
    }
    #[allow(deprecated)]
    let asked = tokio::time::timeout(ROOTS_WAIT, context.peer.list_roots()).await;
    match asked {
        #[allow(deprecated)]
        Ok(Ok(listed)) => listed
            .roots
            .iter()
            .filter_map(|root| roots::folder_of(&root.uri))
            .collect(),
        Ok(Err(err)) => {
            log::warn!("MCP client couldn't list its roots: {err}");
            Vec::new()
        }
        Err(_) => Vec::new(),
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

/// A prompt as MCP lists it.
fn listed_prompt(prompt: &prompts::PromptDef) -> Prompt {
    let arguments = prompt
        .arguments
        .iter()
        .map(|arg| {
            PromptArgument::new(arg.name)
                .with_description(arg.description)
                .with_required(arg.required)
        })
        .collect();
    Prompt::new(prompt.name, Some(prompt.description), Some(arguments)).with_title(prompt.title)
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

/// A tool's answer, redacted, as MCP carries it, with `changes`: a field
/// of every structured result (`{ "items": [] }` when nothing changed, so
/// the AI app sees it's checked each time, not only once something
/// happens), or, after an error, a second block of text when there are any.
/// A value that isn't an object is wrapped in one: older clients only take
/// an object as structured content.
fn answer(result: &Result<Value, String>, changes: Option<&Changes>) -> CallToolResult {
    match result {
        Ok(value) => {
            let mut fields = match value.clone() {
                Value::Object(fields) => fields,
                other => Map::from_iter([("result".to_string(), other)]),
            };
            let changes = changes.cloned().unwrap_or_default();
            fields.insert(
                "changes".to_string(),
                serde_json::to_value(&changes).unwrap_or(Value::Null),
            );
            CallToolResult::structured(redact::value(Value::Object(fields)))
        }
        Err(message) => {
            let mut blocks = vec![ContentBlock::text(redact::text(message))];
            if let Some(changes) = changes {
                blocks.push(ContentBlock::text(redact::text(&changes.as_text())));
            }
            CallToolResult::error(blocks)
        }
    }
}

impl ServerHandler for RezureServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_completions()
                .enable_tools()
                .enable_tool_list_changed()
                .enable_resources()
                .enable_resources_subscribe()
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
        self.ctx
            .mcp
            .sessions
            .name(&self.ctx, &self.session.id, &name);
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
        // A 2026-07-28 app names itself on each request, not once.
        self.ctx
            .mcp
            .sessions
            .name(&self.ctx, &self.session.id, &client);
        let args = request.arguments.clone().unwrap_or_default();
        let args_value = Value::Object(args.clone());

        let progress = request
            .progress_token()
            .or_else(|| context.meta.get_progress_token())
            .map(|token| Reporter::new(token, context.peer.clone()));
        let roots = match self.find(&request.name) {
            Some(tool) if tool.takes_project() && !args.contains_key("project") => {
                workspace_folders(&context).await
            }
            _ => Vec::new(),
        };
        let gate = match self.find(&request.name) {
            Some(tool) if access::check(&tool.meta, self.level()) == Decision::NeedsApproval => {
                match self
                    .ask_approval(tool, &args, &client, &request, &context)
                    .await
                {
                    // Not an answer yet: nothing ran, nothing to record.
                    Gate::Ask(input) => return Ok(CallToolResponse::InputRequired(input)),
                    Gate::Settled(settled) => Some(settled),
                }
            }
            _ => None,
        };
        let (approval, result) = self
            .run_tool(&request.name, args, &client, roots, progress, gate)
            .await;
        // After the call: what others did while it ran is news too.
        let me = Actor::Mcp {
            client: client.clone(),
        };
        let changes = self.session.seen.take(&self.ctx.activity, &me);
        let response = answer(&result, changes.as_ref());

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
                .with_description(
                    "What's going on right now: services and who's at each, active PHP/Node/\
                     Composer/PostgreSQL versions, the database profile, running dev servers, \
                     shares and MCP jobs. Can be subscribed to: updated whenever it changes.",
                )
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
        let jobs = self.jobs.clone();
        let level = self.level();
        let read = tokio::task::spawn_blocking(move || resource_text(&ctx, &jobs, &uri, level))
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
        let level = self.level();
        Ok(ListPromptsResult::with_all_items(
            prompts::REGISTRY
                .iter()
                .filter(|prompt| access::prompt_visible(&prompt.meta, level))
                .map(listed_prompt)
                .collect(),
        ))
    }

    /// A prompt's workflow as one user message, for the current level: a
    /// prompt above it is refused like a tool would be.
    async fn get_prompt(
        &self,
        request: GetPromptRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<GetPromptResponse, ErrorData> {
        let level = self.level();
        let prompt = prompts::find(&request.name)
            .filter(|prompt| access::prompt_visible(&prompt.meta, level))
            .ok_or_else(|| {
                let available: Vec<&str> = prompts::REGISTRY
                    .iter()
                    .filter(|prompt| access::prompt_visible(&prompt.meta, level))
                    .map(|prompt| prompt.name)
                    .collect();
                ErrorData::invalid_params(
                    format!(
                        "Rezure has no prompt {} at this access level. Available: {}",
                        request.name,
                        available.join(", ")
                    ),
                    None,
                )
            })?;
        let args = request.arguments.clone().unwrap_or_default();
        let text = prompts::render(prompt, level, &args)
            .map_err(|err| ErrorData::invalid_params(redact::text(&err.to_string()), None))?;
        Ok(GetPromptResult::new(vec![PromptMessage::new_text(
            Role::User,
            redact::text(&text),
        )])
        .with_description(prompt.description)
        .into())
    }

    /// Completions for a prompt's argument: projects, databases, frameworks
    /// and ports, as Rezure has them. Nothing for a prompt above the level.
    async fn complete(
        &self,
        request: CompleteRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CompleteResult, ErrorData> {
        let level = self.level();
        let completes = request
            .r#ref
            .as_prompt_name()
            .and_then(prompts::find)
            .filter(|prompt| access::prompt_visible(&prompt.meta, level))
            .and_then(|prompt| {
                prompt
                    .arguments
                    .iter()
                    .find(|arg| arg.name == request.argument.name)
            })
            .and_then(|arg| arg.completes);
        let Some(completes) = completes else {
            return Ok(CompleteResult::default());
        };
        let ctx = self.ctx.clone();
        let typed = request.argument.value.clone();
        let mut values =
            tokio::task::spawn_blocking(move || prompts::complete(&ctx, completes, &typed))
                .await
                .map_err(|err| ErrorData::internal_error(err.to_string(), None))?;
        let total = values.len();
        values.truncate(CompletionInfo::MAX_VALUES);
        let info = CompletionInfo::with_pagination(
            values,
            u32::try_from(total).ok(),
            total > CompletionInfo::MAX_VALUES,
        )
        .map_err(|err| ErrorData::internal_error(err, None))?;
        Ok(CompleteResult::new(info))
    }

    /// A client that opened with `initialize` subscribing to a resource:
    /// only `rezure://status` changes on its own (the guide is fixed, and
    /// the machine resource is re-read on demand).
    #[allow(deprecated)]
    async fn subscribe(
        &self,
        request: SubscribeRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<(), ErrorData> {
        if request.uri != STATUS_URI {
            return Err(ErrorData::invalid_params(
                format!(
                    "Only {STATUS_URI} can be subscribed to, not {}",
                    request.uri
                ),
                None,
            ));
        }
        self.session.status_subscribed.store(true, Ordering::SeqCst);
        Ok(())
    }

    #[allow(deprecated)]
    async fn unsubscribe(
        &self,
        request: UnsubscribeRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<(), ErrorData> {
        if request.uri == STATUS_URI {
            self.session
                .status_subscribed
                .store(false, Ordering::SeqCst);
        }
        Ok(())
    }

    fn accepted_subscription_filter(
        &self,
        requested: &SubscriptionFilter,
    ) -> Option<SubscriptionFilter> {
        let mut accepted = requested.supported_by(&self.get_info().capabilities);
        accepted.resource_subscriptions = accepted
            .resource_subscriptions
            .map(|uris| {
                uris.into_iter()
                    .filter(|uri| uri == STATUS_URI)
                    .collect::<Vec<_>>()
            })
            .filter(|uris| !uris.is_empty());
        Some(accepted)
    }

    /// A 2026-07-28 client's subscription: told its tool and prompt lists
    /// changed whenever the access level does, and `rezure://status`
    /// changed whenever it does if it asked for that, until it stops
    /// listening. (Clients that opened with `initialize` hear it from
    /// [`follow_level`] and [`follow_status`].)
    async fn listen(&self, context: SubscriptionContext) -> Result<(), ErrorData> {
        let mut levels = self.ctx.mcp.subscribe();
        let wants_status = context
            .accepted()
            .resource_subscriptions
            .as_ref()
            .is_some_and(|uris| uris.iter().any(|uri| uri == STATUS_URI));
        let mut status = StatusWatch::with_window(&self.ctx.activity, self.status_window);
        loop {
            tokio::select! {
                _ = context.cancelled() => return Ok(()),
                updated = status.changed(), if wants_status => {
                    if !updated {
                        return Ok(());
                    }
                    let _ = context.sink().notify_resource_updated(STATUS_URI).await;
                }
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
fn resource_text(
    ctx: &Ctx,
    jobs: &Jobs,
    uri: &str,
    level: Level,
) -> Option<Result<String, AppError>> {
    let version = env!("CARGO_PKG_VERSION");
    match uri {
        GUIDE_URI => Some(agent_docs::guide(version)),
        MACHINE_URI => Some(agent_docs::agents_md(ctx, version)),
        STATUS_URI => Some(
            serde_json::to_string(&status::summary(ctx, jobs, level))
                .map_err(|err| AppError::Io(format!("could not encode the status: {err}"))),
        ),
        _ => None,
    }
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
    let session = Arc::clone(&server.session);
    let ctx = server.ctx.clone();
    let status = StatusWatch::with_window(&server.ctx.activity, server.status_window);
    let running = match serve_server_with_ct(server, transport, stop.clone()).await {
        Ok(running) => running,
        Err(err) => {
            log::warn!("MCP session {} didn't start: {err}", session.id);
            return;
        }
    };
    ctx.mcp.sessions.open(&ctx, &session.id);
    if let Some(name) = lock(&session.client).clone() {
        ctx.mcp.sessions.name(&ctx, &session.id, &name);
    }
    let follower = tokio::spawn(follow_level(levels, running.peer().clone(), stop));
    let status_follower = tokio::spawn(follow_status(
        status,
        Arc::clone(&session),
        running.peer().clone(),
    ));
    let _ = running.waiting().await;
    follower.abort();
    status_follower.abort();
    ctx.mcp.sessions.close(&ctx, &session.id);
    log::info!("MCP session {} closed", session.id);
}

/// Tells a client that opened with `initialize` and subscribed to
/// `rezure://status` each time it changes (2026-07-28 clients hear it
/// through their subscription, see [`RezureServer::listen`]).
async fn follow_status(mut status: StatusWatch, session: Arc<Session>, peer: Peer<RoleServer>) {
    while status.changed().await {
        if session.status_subscribed.load(Ordering::SeqCst) && peer.peer_info().is_some() {
            let _ = peer
                .notify_resource_updated(ResourceUpdatedNotificationParam::new(STATUS_URI))
                .await;
        }
    }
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
