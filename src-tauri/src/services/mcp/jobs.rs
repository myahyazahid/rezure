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
//! Jobs live in memory only. A finished one is kept for [`KEPT_FOR`], then
//! forgotten.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::{Map, Value};
use tokio::sync::watch;

use super::tools::{self, ToolDef};
use crate::services::activity::Actor;
use crate::services::ctx::Ctx;
use crate::services::ops_lock::actor_label;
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
    /// Stopped by the user, from Rezure's own window.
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
}

/// How a finished job ended.
struct Finished {
    status: JobStatus,
    result: Option<Value>,
    error: Option<String>,
    stopped_by: Option<Actor>,
    at: Instant,
}

/// One job.
pub struct Job {
    id: String,
    session: String,
    tool: &'static str,
    cancellable: bool,
    started_at: u64,
    claim: Claim,
    operations: Operations,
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
        JobView {
            job_id: self.id.clone(),
            tool: self.tool.to_string(),
            status: finished
                .as_ref()
                .map_or(JobStatus::Running, |done| done.status),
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
                .map(actor_label),
        }
    }

    /// Its outcome as a tool answer, once finished: the result, or the
    /// message the AI app reads. `None` while it runs.
    pub fn outcome(&self) -> Option<Result<Value, String>> {
        let finished = lock(&self.finished);
        let done = finished.as_ref()?;
        Some(match (&done.result, done.status) {
            (Some(result), _) => Ok(result.clone()),
            (None, JobStatus::InterruptedByUser) => Err(format!(
                "{} - stopped by the user from Rezure. Don't start it again without asking them.",
                done.error.as_deref().unwrap_or("stopped")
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
        });
        self.done.send_replace(true);
    }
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
        self.prune_at(Instant::now());
        let id = uuid::Uuid::new_v4().to_string();
        let claim = Claim::new(id.clone());
        let job = Arc::new(Job {
            id: id.clone(),
            session: session.to_string(),
            tool: tool.name,
            cancellable: tool.job == JobKind::Cancellable,
            started_at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|elapsed| elapsed.as_millis() as u64)
                .unwrap_or(0),
            claim: claim.clone(),
            operations: ctx.operations.clone(),
            finished: Mutex::new(None),
            done: watch::Sender::new(false),
        });
        lock(&self.0).insert(id, Arc::clone(&job));

        let run_ctx = ctx.claiming(claim);
        let jobs = self.clone();
        let session = session.to_string();
        let running = tokio::task::spawn_blocking(move || {
            (tool.run)(&tools::Call {
                ctx: &run_ctx,
                actor,
                args: &args,
                session: &session,
                jobs: &jobs,
            })
            .map_err(|err| err.to_string())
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
    };

    static SLOW: ToolDef = ToolDef {
        name: "test_slow",
        title: "slow",
        description: "slow",
        meta: ToolMeta::manage(),
        job: JobKind::Cancellable,
        input_schema: schema,
        run: slow,
    };

    fn ctx() -> Ctx {
        Ctx::for_test(ServiceManager::new(Vec::new())).0
    }

    fn mcp() -> Actor {
        Actor::Mcp {
            client: "Claude Code".to_string(),
        }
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

        assert!(!job.wait(Duration::from_millis(50)).await);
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
        assert!(view.stopped_by.unwrap().contains("Claude Code"));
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
        assert_eq!(job.view().status, JobStatus::InterruptedByUser);
        let message = job.outcome().unwrap().unwrap_err();
        assert!(message.contains("stopped by the user"), "{message}");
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
