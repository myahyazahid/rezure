//! Jobs: how a tool that takes longer than an AI app waits for a call (an
//! install, a new project, an export) still works (TahapMCP-06).
//!
//! A long tool runs as a job. The call waits a few seconds; a job done by
//! then answers like any tool, one still running answers with its `jobId`,
//! and the AI app follows it with `get_job` (or stops it with `cancel_job`).
//! Built on `Progress` and `CancelToken` (TahapFND-05): the job reserves an
//! id and a cancel token ([`Claim`]) that the operation the action starts
//! takes as its own, so:
//!
//! - the job's id **is** the operation's id, the one in the progress events
//!   the UI shows, labelled with the AI app's name;
//! - stopping it from the UI (the install's Cancel) and from `cancel_job`
//!   pull the same token, and the job can tell which: the user's is
//!   `interrupted_by_user`.
//!
//! The user can also overtake a job without stopping it: press Stop while
//! the AI app is starting a service, and the stop waits for the start, then
//! undoes it. `ops_lock` notes that wait (`OpsLock::waits_on`), and the job
//! reads `interrupted_by_user` too (TahapMCP-07). Either way the job says
//! what the user did (`userAction`).
//!
//! Jobs live in memory only. A finished one is kept for [`KEPT_FOR`], then
//! forgotten.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::{Map, Value};
use tokio::sync::watch;

use super::changes;
use super::tools::{self, ToolDef};
use crate::services::activity::Actor;
use crate::services::ctx::Ctx;
use crate::services::ops_lock::{OpsLock, Wait};
use crate::services::progress::{Claim, Operations, Status};
use crate::utils::error::AppError;
use crate::utils::sync::lock;

/// How long a finished job's result is kept.
pub const KEPT_FOR: Duration = Duration::from_secs(30 * 60);

/// Whether a tool may outlast a call, and whether it can be stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobKind {
    /// Answers within the call, always.
    Quick,
    /// May outlast the call: runs as a job.
    Long,
    /// Runs as a job and may be stopped part-way (a download, an export).
    Cancellable,
}

/// Where a job is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Running,
    Succeeded,
    Failed,
    /// Stopped through `cancel_job` (or by Rezure itself).
    Cancelled,
    /// Stopped by the user, from Rezure's own window — or overtaken: the
    /// user did something else with what it was working on while it ran
    /// (`userAction` says what).
    InterruptedByUser,
}

/// A job as the AI app reads it (`get_job`, `list_jobs`, a call that
/// outlasted its wait).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JobView {
    pub job_id: String,
    pub tool: String,
    pub status: JobStatus,
    pub cancellable: bool,
    /// When it started, in milliseconds since the Unix epoch.
    pub started_at: u64,
    /// Where it's at, while it runs and has said.
    pub progress: Option<Status>,
    /// The tool's result, once it succeeded.
    pub result: Option<Value>,
    /// Why it failed or stopped.
    pub error: Option<String>,
    /// Who stopped it, in words, when it was stopped.
    pub stopped_by: Option<String>,
    /// What the user did to it from Rezure, when they stopped or overtook
    /// it. Ask them before doing it again.
    pub user_action: Option<String>,
}

/// How a finished job ended.
struct Finished {
    status: JobStatus,
    result: Option<Value>,
    error: Option<String>,
    stopped_by: Option<Actor>,
    at: Instant,
    /// When, in milliseconds since the Unix epoch.
    at_ms: u64,
}

/// One job.
pub struct Job {
    id: String,
    session: String,
    tool: &'static str,
    /// Who it runs for: the AI app.
    actor: Actor,
    cancellable: bool,
    started_at: u64,
    claim: Claim,
    operations: Operations,
    ops: OpsLock,
    finished: Mutex<Option<Finished>>,
    done: watch::Sender<bool>,
}

impl Job {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn is_finished(&self) -> bool {
        lock(&self.finished).is_some()
    }

    /// Who it runs for.
    pub fn actor(&self) -> &Actor {
        &self.actor
    }

    /// The user's first move on what this job held while it held it: a
    /// Stop pressed during its start, say. Only what the user waited for
    /// counts — the supervisor or another app waiting is no interruption.
    fn overtaken(&self, finished_at: Option<u64>) -> Option<Wait> {
        self.ops
            .waits_on(&self.actor, self.started_at)
            .into_iter()
            .find(|wait| {
                wait.waiter == Actor::Ui && finished_at.is_none_or(|end| wait.holder.since <= end)
            })
    }

    /// Its status and what the user did to it, given how it ended.
    fn standing(&self, finished: Option<&Finished>) -> (JobStatus, Option<String>) {
        let Some(done) = finished else {
            // Still running: it may already be overtaken, and says so.
            return (
                JobStatus::Running,
                self.overtaken(None).map(|wait| overtaken_words(&wait)),
            );
        };
        if done.status == JobStatus::InterruptedByUser {
            return (
                done.status,
                Some("pressed Cancel on it in Rezure's window.".to_string()),
            );
        }
        match self.overtaken(Some(done.at_ms)) {
            Some(wait) if done.status != JobStatus::Cancelled => {
                (JobStatus::InterruptedByUser, Some(overtaken_words(&wait)))
            }
            _ => (done.status, None),
        }
    }

    /// Waits until it's finished, or `timeout`. Whether it finished.
    pub async fn wait(&self, timeout: Duration) -> bool {
        let mut done = self.done.subscribe();
        let finished = tokio::time::timeout(timeout, done.wait_for(|done| *done))
            .await
            .is_ok();
        finished
    }

    /// Where its operation is at, while it runs.
    pub fn progress(&self) -> Option<Status> {
        self.operations.get(&self.id).and_then(|op| op.status())
    }

    pub fn view(&self) -> JobView {
        let finished = lock(&self.finished);
        let (status, user_action) = self.standing(finished.as_ref());
        JobView {
            job_id: self.id.clone(),
            tool: self.tool.to_string(),
            status,
            cancellable: self.cancellable,
            started_at: self.started_at,
            progress: if finished.is_none() {
                self.progress()
            } else {
                None
            },
            result: finished.as_ref().and_then(|done| done.result.clone()),
            error: finished.as_ref().and_then(|done| done.error.clone()),
            stopped_by: finished
                .as_ref()
                .and_then(|done| done.stopped_by.as_ref())
                .map(|by| {
                    if *by == self.actor {
                        "you, with cancel_job".to_string()
                    } else {
                        changes::who(by)
                    }
                }),
            user_action,
        }
    }

    /// Its outcome as a tool answer, once finished: the result, or the
    /// message the AI app reads. `None` while it runs.
    pub fn outcome(&self) -> Option<Result<Value, String>> {
        let finished = lock(&self.finished);
        let done = finished.as_ref()?;
        let (status, user_action) = self.standing(Some(done));
        Some(match (&done.result, status) {
            // It did what it was asked, and then the user undid it: the
            // result stands, with what the user did beside it.
            (Some(result), JobStatus::InterruptedByUser) => {
                let mut result = match result.clone() {
                    Value::Object(fields) => fields,
                    other => Map::from_iter([("result".to_string(), other)]),
                };
                result.insert(
                    "interruptedByUser".to_string(),
                    Value::String(format!(
                        "The user {} Don't do it again without asking them.",
                        user_action.as_deref().unwrap_or("stepped in from Rezure.")
                    )),
                );
                Ok(Value::Object(result))
            }
            (Some(result), _) => Ok(result.clone()),
            (None, JobStatus::InterruptedByUser) => Err(format!(
                "{} - the user {} Don't start it again without asking them.",
                done.error.as_deref().unwrap_or("stopped"),
                user_action.as_deref().unwrap_or("stopped it from Rezure.")
            )),
            (None, _) => Err(done
                .error
                .clone()
                .unwrap_or_else(|| "it failed".to_string())),
        })
    }

    /// Asks it to stop, for `actor`. Refused when it can't be stopped or
    /// has already finished.
    pub fn cancel(&self, actor: Actor) -> Result<JobView, AppError> {
        if !self.cancellable {
            return Err(AppError::InvalidArgument {
                name: "job_id".to_string(),
                reason: format!("{} ({}) can't be stopped part-way", self.id, self.tool),
            });
        }
        if self.is_finished() {
            return Err(AppError::InvalidArgument {
                name: "job_id".to_string(),
                reason: format!("{} has already finished", self.id),
            });
        }
        self.claim.cancel_token().cancel_by(actor);
        Ok(self.view())
    }

    /// Records how it ended. Stopped means the token was pulled before it
    /// failed: by the user (`interrupted_by_user`) or anyone else.
    fn finish(&self, result: Result<Value, String>) {
        let token = self.claim.cancel_token();
        let (status, result, error, stopped_by) = match result {
            Ok(value) => (JobStatus::Succeeded, Some(value), None, None),
            Err(error) if token.is_cancelled() => {
                let by = token.cancelled_by();
                let status = if by == Some(Actor::Ui) {
                    JobStatus::InterruptedByUser
                } else {
                    JobStatus::Cancelled
                };
                (status, None, Some(error), by)
            }
            Err(error) => (JobStatus::Failed, None, Some(error), None),
        };
        *lock(&self.finished) = Some(Finished {
            status,
            result,
            error,
            stopped_by,
            at: Instant::now(),
            at_ms: now_ms(),
        });
        self.done.send_replace(true);
    }
}

/// What the user did to a job's resource while it held it, in words:
/// "asked to stop mysql from Rezure while this job was starting it; …".
fn overtaken_words(wait: &Wait) -> String {
    let what = match wait.resource.split_once(':') {
        Some(("service", id)) => id.to_string(),
        Some((_, rest)) => rest.replacen('@', " ", 1),
        None => wait.resource.clone(),
    };
    format!(
        "asked to {} {what} from Rezure while this job was {} it; Rezure did that as soon as \
         the job let go.",
        wait.operation.replace('_', " "),
        gerund(&wait.holder.operation)
    )
}

/// "starting", "stopping", "installing"…, for an operation's verb.
fn gerund(operation: &str) -> String {
    match operation {
        "stop" => "stopping".to_string(),
        "force_stop" => "force-stopping".to_string(),
        other => format!("{}ing", other.trim_end_matches('e')),
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

/// Every job, across sessions. A cheap handle: one per running server,
/// shared by its sessions.
#[derive(Clone, Default)]
pub struct Jobs(Arc<Mutex<HashMap<String, Arc<Job>>>>);

impl Jobs {
    pub fn new() -> Self {
        Self::default()
    }

    /// Starts `tool` with `args` as a job of `session`, for `actor`: in a
    /// task of its own, through a context that hands the job's id and
    /// cancel token to the operation the action starts. Needs a Tokio
    /// runtime.
    pub fn start(
        &self,
        ctx: &Ctx,
        session: &str,
        tool: &'static ToolDef,
        args: Map<String, Value>,
        actor: Actor,
    ) -> Arc<Job> {
        self.start_with_roots(ctx, session, tool, args, actor, Vec::new())
    }

    /// [`Jobs::start`], with the AI app's workspace folders for a tool that
    /// takes a `project` (see `roots`).
    pub fn start_with_roots(
        &self,
        ctx: &Ctx,
        session: &str,
        tool: &'static ToolDef,
        args: Map<String, Value>,
        actor: Actor,
        roots: Vec<String>,
    ) -> Arc<Job> {
        self.prune_at(Instant::now());
        let id = uuid::Uuid::new_v4().to_string();
        let claim = Claim::new(id.clone());
        let job = Arc::new(Job {
            id: id.clone(),
            session: session.to_string(),
            tool: tool.name,
            actor: actor.clone(),
            cancellable: tool.job == JobKind::Cancellable,
            started_at: now_ms(),
            claim: claim.clone(),
            operations: ctx.operations.clone(),
            ops: ctx.ops.clone(),
            finished: Mutex::new(None),
            done: watch::Sender::new(false),
        });
        lock(&self.0).insert(id, Arc::clone(&job));

        let run_ctx = ctx.claiming(claim);
        let jobs = self.clone();
        let session = session.to_string();
        let running = tokio::task::spawn_blocking(move || {
            let me = actor.clone();
            (tool.run)(&tools::Call {
                ctx: &run_ctx,
                actor,
                args: &args,
                session: &session,
                jobs: &jobs,
                roots: &roots,
            })
            .map_err(|err| changes::error_message(&err, &me))
        });
        let finishing = Arc::clone(&job);
        tokio::spawn(async move {
            let result = running.await.unwrap_or_else(|err| {
                Err(format!("{} stopped unexpectedly: {err}", finishing.tool))
            });
            finishing.finish(result);
        });
        job
    }

    /// The job `id`, while it's kept.
    pub fn get(&self, id: &str) -> Option<Arc<Job>> {
        self.prune_at(Instant::now());
        lock(&self.0).get(id).cloned()
    }

    /// The job `id`, or an error listing `session`'s jobs.
    pub fn find(&self, id: &str, session: &str) -> Result<Arc<Job>, AppError> {
        self.get(id).ok_or_else(|| AppError::InvalidChoice {
            what: "job of this session".to_string(),
            value: id.to_string(),
            available: self
                .of_session(session)
                .iter()
                .map(|job| job.id.clone())
                .collect(),
        })
    }

    /// `session`'s jobs, oldest first.
    pub fn of_session(&self, session: &str) -> Vec<Arc<Job>> {
        self.prune_at(Instant::now());
        let mut jobs: Vec<Arc<Job>> = lock(&self.0)
            .values()
            .filter(|job| job.session == session)
            .cloned()
            .collect();
        jobs.sort_by_key(|job| job.started_at);
        jobs
    }

    /// Every job still running, whichever session started it.
    pub fn running(&self) -> Vec<Arc<Job>> {
        lock(&self.0)
            .values()
            .filter(|job| !job.is_finished())
            .cloned()
            .collect()
    }

    /// Forgets the jobs that finished more than [`KEPT_FOR`] before `now`.
    fn prune_at(&self, now: Instant) {
        lock(&self.0).retain(|_, job| {
            lock(&job.finished)
                .as_ref()
                .is_none_or(|done| now.saturating_duration_since(done.at) < KEPT_FOR)
        });
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::services::mcp::access::ToolMeta;
    use crate::services::ServiceManager;

    fn schema() -> Value {
        json!({ "type": "object" })
    }

    fn quick(_call: &tools::Call<'_>) -> Result<Value, AppError> {
        Ok(json!({ "done": true }))
    }

    /// Reports progress, then runs until cancelled or `rounds` are up.
    fn slow(call: &tools::Call<'_>) -> Result<Value, AppError> {
        let progress = call.ctx.progress(call.actor.clone());
        let rounds = call
            .args
            .get("rounds")
            .and_then(Value::as_u64)
            .unwrap_or(500);
        for round in 0..rounds {
            progress.step("downloading", Some((round % 100) as u8), None);
            progress.check_cancelled("downloading PHP 8.4.1")?;
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(json!({ "installed": "8.4.1" }))
    }

    static QUICK: ToolDef = ToolDef {
        name: "test_quick",
        title: "quick",
        description: "quick",
        meta: ToolMeta::manage(),
        job: JobKind::Long,
        input_schema: schema,
        run: quick,
        summary: None,
    };

    static SLOW: ToolDef = ToolDef {
        name: "test_slow",
        title: "slow",
        description: "slow",
        meta: ToolMeta::manage(),
        job: JobKind::Cancellable,
        input_schema: schema,
        run: slow,
        summary: None,
    };

    fn ctx() -> Ctx {
        Ctx::for_test(ServiceManager::new(Vec::new())).0
    }

    fn mcp() -> Actor {
        Actor::Mcp {
            client: "Claude Code".to_string(),
        }
    }

    /// Waits until `done`, however long a busy machine takes (up to 30 s),
    /// rather than sleeping a guessed time.
    async fn until(what: &str, done: impl Fn() -> bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while !done() {
            assert!(
                std::time::Instant::now() < deadline,
                "never happened: {what}"
            );
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }

    fn mysql_held(ctx: &Ctx) -> bool {
        ctx.ops.holder("service:mysql").is_some()
    }

    fn rounds(n: u64) -> Map<String, Value> {
        let Value::Object(args) = json!({ "rounds": n }) else {
            unreachable!()
        };
        args
    }

    #[tokio::test]
    async fn a_quick_job_finishes_with_its_result() {
        let jobs = Jobs::new();
        let job = jobs.start(&ctx(), "s-1", &QUICK, Map::new(), mcp());

        assert!(job.wait(Duration::from_secs(5)).await);
        assert_eq!(job.outcome(), Some(Ok(json!({ "done": true }))));
        assert_eq!(job.view().status, JobStatus::Succeeded);
    }

    #[tokio::test]
    async fn a_long_job_reports_progress_under_its_own_id_until_it_succeeds() {
        let ctx = ctx();
        let jobs = Jobs::new();
        let job = jobs.start(&ctx, "s-1", &SLOW, rounds(30), mcp());

        until("the first step", || job.view().progress.is_some()).await;
        let view = job.view();
        assert_eq!(view.status, JobStatus::Running);
        assert_eq!(view.progress.unwrap().step, "downloading");
        // The operation the UI sees carries the job's id, and the AI app.
        let operation = ctx.operations.get(job.id()).expect("the job's operation");
        assert_eq!(operation.actor(), &mcp());

        assert!(job.wait(Duration::from_secs(5)).await);
        let view = job.view();
        assert_eq!(view.status, JobStatus::Succeeded);
        assert_eq!(view.result, Some(json!({ "installed": "8.4.1" })));
        assert!(view.progress.is_none());
    }

    #[tokio::test]
    async fn cancel_job_stops_it_as_cancelled() {
        let jobs = Jobs::new();
        let job = jobs.start(&ctx(), "s-1", &SLOW, Map::new(), mcp());
        assert!(!job.wait(Duration::from_millis(30)).await);

        job.cancel(mcp()).unwrap();

        assert!(job.wait(Duration::from_secs(5)).await);
        let view = job.view();
        assert_eq!(view.status, JobStatus::Cancelled);
        assert!(view.error.unwrap().contains("cancelled"));
        assert_eq!(view.stopped_by.as_deref(), Some("you, with cancel_job"));
        // Finished: nothing left to cancel.
        assert!(job.cancel(mcp()).is_err());
    }

    /// The install's Cancel button in Rezure: the same token, pulled by the
    /// user — the job reads as interrupted by them.
    #[tokio::test]
    async fn stopping_it_from_the_ui_is_interrupted_by_user() {
        let ctx = ctx();
        let jobs = Jobs::new();
        let job = jobs.start(&ctx, "s-1", &SLOW, Map::new(), mcp());
        assert!(!job.wait(Duration::from_millis(30)).await);

        assert!(ctx.operations.cancel(job.id(), Actor::Ui));

        assert!(job.wait(Duration::from_secs(5)).await);
        let view = job.view();
        assert_eq!(view.status, JobStatus::InterruptedByUser);
        assert!(view.user_action.unwrap().contains("pressed Cancel"));
        assert_eq!(view.stopped_by.as_deref(), Some("the user, in Rezure"));
        let message = job.outcome().unwrap().unwrap_err();
        assert!(message.contains("the user pressed Cancel"), "{message}");
        assert!(message.contains("without asking them"), "{message}");
    }

    /// A start stand-in: holds `service:mysql` like `lifecycle::start` would
    /// for `rounds` × 10 ms.
    fn starts(call: &tools::Call<'_>) -> Result<Value, AppError> {
        let _held = call.ctx.ops.acquire(
            &["service:mysql"],
            call.actor.clone(),
            "start",
            crate::services::ops_lock::Mode::Try,
        )?;
        let rounds = call
            .args
            .get("rounds")
            .and_then(Value::as_u64)
            .unwrap_or(30);
        std::thread::sleep(Duration::from_millis(10 * rounds));
        Ok(json!({ "status": "running" }))
    }

    static STARTS: ToolDef = ToolDef {
        name: "test_start",
        title: "start",
        description: "start",
        meta: ToolMeta::manage(),
        job: JobKind::Long,
        input_schema: schema,
        run: starts,
        summary: None,
    };

    /// Kept shut until `a_user_action_waiting_on_the_job_interrupts_it` has
    /// seen what it checks while the job holds mysql. Only that test uses it.
    static RELEASE: std::sync::Mutex<bool> = std::sync::Mutex::new(false);
    static RELEASED: std::sync::Condvar = std::sync::Condvar::new();

    /// [`starts`], holding `service:mysql` until [`RELEASE`] opens rather
    /// than for a set time, so a busy machine can't let go of it early.
    fn starts_until_released(call: &tools::Call<'_>) -> Result<Value, AppError> {
        let _held = call.ctx.ops.acquire(
            &["service:mysql"],
            call.actor.clone(),
            "start",
            crate::services::ops_lock::Mode::Try,
        )?;
        let mut open = RELEASE.lock().unwrap();
        while !*open {
            open = RELEASED.wait(open).unwrap();
        }
        Ok(json!({ "status": "running" }))
    }

    static STARTS_UNTIL_RELEASED: ToolDef = ToolDef {
        name: "test_start_until_released",
        title: "start",
        description: "start",
        meta: ToolMeta::manage(),
        job: JobKind::Long,
        input_schema: schema,
        run: starts_until_released,
        summary: None,
    };

    /// The user acting on mysql while the job holds it, from another thread
    /// as the UI would: waits, then does it.
    fn user_does(ctx: &Ctx, operation: &'static str) -> std::thread::JoinHandle<()> {
        let ops = ctx.ops.clone();
        std::thread::spawn(move || {
            let _held = ops
                .acquire(
                    &["service:mysql"],
                    Actor::Ui,
                    operation,
                    crate::services::ops_lock::Mode::Wait(Duration::from_secs(5)),
                )
                .unwrap();
        })
    }

    /// The user presses Stop while the AI app is starting MySQL: the start
    /// goes through, the stop right after it, and the job reads as
    /// interrupted, saying what the user did.
    #[tokio::test]
    async fn a_user_action_waiting_on_the_job_interrupts_it() {
        let ctx = ctx();
        let jobs = Jobs::new();
        let job = jobs.start(&ctx, "s-1", &STARTS_UNTIL_RELEASED, Map::new(), mcp());
        until("the job holds mysql", || mysql_held(&ctx)).await;
        let user = user_does(&ctx, "stop");
        until("the user's stop waits on the job", || {
            !ctx.ops.waits_on(&mcp(), 0).is_empty()
        })
        .await;

        // Still running, and already says so.
        let view = job.view();
        assert_eq!(view.status, JobStatus::Running);
        assert!(view.user_action.is_some());

        *RELEASE.lock().unwrap() = true;
        RELEASED.notify_all();
        assert!(job.wait(Duration::from_secs(5)).await);
        user.join().unwrap();
        let view = job.view();
        assert_eq!(view.status, JobStatus::InterruptedByUser);
        assert_eq!(
            view.user_action.as_deref(),
            Some(
                "asked to stop mysql from Rezure while this job was starting it; Rezure did \
                 that as soon as the job let go."
            )
        );
        // What it did still stands in the answer, with the user's move
        // beside it.
        let answer = job.outcome().unwrap().unwrap();
        assert_eq!(answer["status"], "running");
        assert!(answer["interruptedByUser"]
            .as_str()
            .unwrap()
            .starts_with("The user asked to stop mysql"));
    }

    /// The user pressing Start too while the AI app starts it changes
    /// nothing the job did.
    #[tokio::test]
    async fn the_user_doing_the_same_thing_is_no_interruption() {
        let ctx = ctx();
        let jobs = Jobs::new();
        let job = jobs.start(&ctx, "s-1", &STARTS, rounds(20), mcp());
        // Once the job has mysql: the user getting there first would turn
        // the job away instead, which is another test.
        until("the job holds mysql", || mysql_held(&ctx)).await;
        let user = user_does(&ctx, "start");

        assert!(job.wait(Duration::from_secs(5)).await);
        user.join().unwrap();
        let view = job.view();
        assert_eq!(view.status, JobStatus::Succeeded);
        assert!(view.user_action.is_none());
        assert_eq!(job.outcome(), Some(Ok(json!({ "status": "running" }))));
    }

    /// The user stopping it after the job is over is just a change (it's
    /// in `changes`), not an interruption.
    #[tokio::test]
    async fn a_user_action_after_the_job_is_no_interruption() {
        let ctx = ctx();
        let jobs = Jobs::new();
        let job = jobs.start(&ctx, "s-1", &STARTS, rounds(1), mcp());
        assert!(job.wait(Duration::from_secs(5)).await);

        user_does(&ctx, "stop").join().unwrap();

        assert_eq!(job.view().status, JobStatus::Succeeded);
    }

    #[tokio::test]
    async fn a_job_that_cant_be_stopped_says_so() {
        let jobs = Jobs::new();
        let job = jobs.start(&ctx(), "s-1", &QUICK, Map::new(), mcp());
        let err = job.cancel(mcp()).unwrap_err();
        assert!(err.to_string().contains("can't be stopped"), "{err}");
    }

    #[tokio::test]
    async fn a_session_lists_only_its_own_jobs_and_unknown_ids_list_them() {
        let ctx = ctx();
        let jobs = Jobs::new();
        let mine = jobs.start(&ctx, "s-1", &QUICK, Map::new(), mcp());
        jobs.start(&ctx, "s-2", &QUICK, Map::new(), mcp());

        let listed: Vec<String> = jobs
            .of_session("s-1")
            .iter()
            .map(|job| job.id().to_string())
            .collect();
        assert_eq!(listed, [mine.id().to_string()]);

        let err = jobs.find("nope", "s-1").err().unwrap();
        assert!(err.to_string().contains(mine.id()), "{err}");
    }

    /// Kept for half an hour after it finishes, then gone (a clock moved
    /// forward instead of waiting).
    #[tokio::test]
    async fn a_finished_job_is_forgotten_after_half_an_hour() {
        let jobs = Jobs::new();
        let job = jobs.start(&ctx(), "s-1", &QUICK, Map::new(), mcp());
        assert!(job.wait(Duration::from_secs(5)).await);

        jobs.prune_at(Instant::now() + Duration::from_secs(29 * 60));
        assert!(jobs.get(job.id()).is_some());

        jobs.prune_at(Instant::now() + KEPT_FOR + Duration::from_secs(1));
        assert!(lock(&jobs.0).is_empty());
    }

    /// A running job is never pruned, however old.
    #[tokio::test]
    async fn a_running_job_is_kept() {
        let jobs = Jobs::new();
        let job = jobs.start(&ctx(), "s-1", &SLOW, Map::new(), mcp());

        jobs.prune_at(Instant::now() + KEPT_FOR * 4);

        assert!(lock(&jobs.0).contains_key(job.id()));
        assert_eq!(jobs.running().len(), 1);
        job.cancel(mcp()).unwrap();
        assert!(job.wait(Duration::from_secs(5)).await);
    }
}
