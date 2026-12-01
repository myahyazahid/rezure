//! Progress and cancellation for long operations: [`Progress`] and
//! [`CancelToken`].
//!
//! An install or an export takes seconds to minutes, and two kinds of caller
//! need to follow it: the UI (progress bars, through the events it already
//! listens to) and, in v3.9, an MCP job (`notifications/progress`,
//! `cancel_job`). One `Progress` per operation serves both:
//!
//! - **Who and which.** Every event it sends carries the operation's
//!   `operationId` and `actor`, added to the payload the frontend already
//!   reads. Event names don't change.
//! - **Where it's at.** [`Progress::step`] keeps the latest step, percent and
//!   message, for a caller that asks rather than listens ([`Progress::status`]).
//! - **Stopping it.** The operation checks its [`CancelToken`] between steps
//!   and cleans up what it left half done.
//!
//! Make one with [`Ctx::progress`](crate::services::ctx::Ctx::progress).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};

use serde::Serialize;
use serde_json::{json, Value};

use crate::services::activity::Actor;
use crate::services::ctx::EventSink;
use crate::utils::error::AppError;
use crate::utils::sync::lock;

/// Sent once an operation reported through [`Progress::finish`] is over,
/// with its `operationId`, `actor` and whether it worked — so a page showing
/// its progress can stop, whoever started it.
pub const FINISHED_EVENT: &str = "operation://finished";

/// Asks an operation to stop. Clones share one flag: whoever holds a clone
/// can cancel, and the operation sees it at its next check. It also keeps
/// who asked, so the operation's caller can tell "the user stopped it" from
/// "the AI app did" (`interrupted_by_user` in an MCP job).
#[derive(Debug, Clone, Default)]
pub struct CancelToken {
    cancelled: Arc<AtomicBool>,
    by: Arc<Mutex<Option<Actor>>>,
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    /// [`CancelToken::cancel`], remembering `actor` as who asked. The first
    /// to ask is the one kept.
    pub fn cancel_by(&self, actor: Actor) {
        lock(&self.by).get_or_insert(actor);
        self.cancel();
    }

    /// Who cancelled it, when that was said.
    pub fn cancelled_by(&self) -> Option<Actor> {
        lock(&self.by).clone()
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    /// `Err(AppError::Cancelled)` once cancelled, naming `what` ("installing
    /// PHP 8.4.1"), so an operation can stop with `?` between its steps.
    pub fn check(&self, what: &str) -> Result<(), AppError> {
        if self.is_cancelled() {
            return Err(AppError::Cancelled(what.to_string()));
        }
        Ok(())
    }
}

/// Where an operation is at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    /// The stage it's in, as a short word: `downloading`, `extracting`.
    pub step: String,
    /// How far through, when that's known.
    pub percent: Option<u8>,
    /// Anything worth adding in words: the last line of output, say.
    pub message: Option<String>,
}

/// One long operation's progress reporting and cancellation. Cheap to
/// clone: clones report for the same operation.
#[derive(Clone)]
pub struct Progress {
    inner: Arc<Inner>,
}

struct Inner {
    operation_id: String,
    actor: Actor,
    cancel: CancelToken,
    events: Arc<dyn EventSink>,
    status: Mutex<Option<Status>>,
}

impl Progress {
    /// A new operation by `actor`, reporting through `events`.
    pub fn new(events: Arc<dyn EventSink>, actor: Actor) -> Self {
        Self::with_parts(
            events,
            actor,
            uuid::Uuid::new_v4().to_string(),
            CancelToken::new(),
        )
    }

    /// A new operation with a given id and token — what a [`Claim`] hands
    /// over.
    pub fn with_parts(
        events: Arc<dyn EventSink>,
        actor: Actor,
        operation_id: String,
        cancel: CancelToken,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                operation_id,
                actor,
                cancel,
                events,
                status: Mutex::new(None),
            }),
        }
    }

    /// Says the operation is over: [`FINISHED_EVENT`], with whether it
    /// worked.
    pub fn finish(&self, ok: bool) {
        self.emit(FINISHED_EVENT, &json!({ "ok": ok }));
    }

    /// Unique to this operation.
    pub fn operation_id(&self) -> &str {
        &self.inner.operation_id
    }

    pub fn actor(&self) -> &Actor {
        &self.inner.actor
    }

    /// The token that stops this operation, for whoever may need to.
    pub fn cancel_token(&self) -> &CancelToken {
        &self.inner.cancel
    }

    /// Shorthand for the token's [`CancelToken::check`].
    pub fn check_cancelled(&self, what: &str) -> Result<(), AppError> {
        self.inner.cancel.check(what)
    }

    /// Sends `event` to the frontend with `payload`, plus this operation's
    /// `operationId` and `actor` beside the payload's own fields. Best-effort
    /// like every event: a payload that can't be serialized is logged and
    /// dropped.
    pub fn emit<P: Serialize + ?Sized>(&self, event: &str, payload: &P) {
        let mut value = match serde_json::to_value(payload) {
            Ok(value) => value,
            Err(err) => {
                log::warn!("could not serialize the {event} event: {err}");
                return;
            }
        };
        if let Value::Object(fields) = &mut value {
            fields.insert(
                "operationId".to_string(),
                Value::String(self.inner.operation_id.clone()),
            );
            if let Ok(actor) = serde_json::to_value(&self.inner.actor) {
                fields.insert("actor".to_string(), actor);
            }
        }
        self.inner.events.emit(event, value);
    }

    /// Records where the operation is at, for [`Progress::status`].
    pub fn step(&self, step: &str, percent: Option<u8>, message: Option<String>) {
        *lock(&self.inner.status) = Some(Status {
            step: step.to_string(),
            percent,
            message,
        });
    }

    /// Where the operation last said it was at, if it has said.
    pub fn status(&self) -> Option<Status> {
        lock(&self.inner.status).clone()
    }
}

/// An id and a cancel token reserved for the next operation started through
/// a context that carries it (`Ctx::claiming`). How an MCP job gets an id
/// before the action it runs has made its `Progress`: the job and the
/// operation share one id, so the UI and the AI app follow the same thing,
/// and cancelling the job works even before the operation has begun.
///
/// Taken once: an action that starts two operations (installing Composer,
/// then creating the project) gives the claimed id to the first.
#[derive(Clone)]
pub struct Claim {
    id: String,
    cancel: CancelToken,
    taken: Arc<AtomicBool>,
}

impl Claim {
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            cancel: CancelToken::new(),
            taken: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn cancel_token(&self) -> &CancelToken {
        &self.cancel
    }

    /// The id and token, the first time it's asked; `None` after.
    pub fn take(&self) -> Option<(String, CancelToken)> {
        (!self.taken.swap(true, Ordering::SeqCst)).then(|| (self.id.clone(), self.cancel.clone()))
    }
}

/// Every operation still running, by id — so the UI can stop one it only
/// knows from its progress events (the install progress bar's Cancel), and
/// an MCP job can read where its operation is at.
///
/// Holds them weakly: an operation is listed for as long as its `Progress`
/// lives, and forgotten once it's done. A cheap handle like the rest of
/// `Ctx`; Tauri manages one.
#[derive(Clone, Default)]
pub struct Operations(Arc<Mutex<HashMap<String, Weak<Inner>>>>);

impl Operations {
    pub fn new() -> Self {
        Self::default()
    }

    /// Lists `progress` (and drops the entries of finished operations).
    pub fn register(&self, progress: &Progress) {
        let mut all = lock(&self.0);
        all.retain(|_, inner| inner.strong_count() > 0);
        all.insert(
            progress.operation_id().to_string(),
            Arc::downgrade(&progress.inner),
        );
    }

    /// The running operation `id`, if it still is.
    pub fn get(&self, id: &str) -> Option<Progress> {
        lock(&self.0)
            .get(id)
            .and_then(Weak::upgrade)
            .map(|inner| Progress { inner })
    }

    /// Asks the running operation `id` to stop, for `actor`. `false` when
    /// there's no such operation (any more): it may just have finished.
    pub fn cancel(&self, id: &str, actor: Actor) -> bool {
        match self.get(id) {
            Some(progress) => {
                progress.cancel_token().cancel_by(actor);
                true
            }
            None => false,
        }
    }
}

/// `done` out of `total` as a whole percentage, capped at 100. `None` when
/// the total isn't known (or is zero).
pub fn percent(done: u64, total: Option<u64>) -> Option<u8> {
    let total = total.filter(|total| *total > 0)?;
    Some((done.saturating_mul(100) / total).min(100) as u8)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::services::ctx::Ctx;
    use crate::services::ServiceManager;

    #[test]
    fn events_carry_the_operation_and_who_started_it() {
        let (ctx, sink) = Ctx::for_test(ServiceManager::new(Vec::new()));
        let progress = ctx.progress(Actor::Mcp {
            client: "Claude Code".to_string(),
        });

        progress.emit("binary://install-progress", &json!({ "id": "php-8.4.1" }));

        let emitted = sink.emitted();
        assert_eq!(emitted.len(), 1);
        assert_eq!(emitted[0].0, "binary://install-progress");
        assert_eq!(
            emitted[0].1,
            json!({
                "id": "php-8.4.1",
                "operationId": progress.operation_id(),
                "actor": { "kind": "mcp", "client": "Claude Code" },
            })
        );
    }

    #[test]
    fn each_operation_gets_its_own_id() {
        let (ctx, _) = Ctx::for_test(ServiceManager::new(Vec::new()));
        assert_ne!(
            ctx.progress(Actor::Ui).operation_id(),
            ctx.progress(Actor::Ui).operation_id()
        );
    }

    #[test]
    fn the_latest_step_is_kept() {
        let (ctx, _) = Ctx::for_test(ServiceManager::new(Vec::new()));
        let progress = ctx.progress(Actor::Ui);
        assert_eq!(progress.status(), None);

        progress.step("downloading", Some(40), None);
        progress
            .clone()
            .step("extracting", None, Some("php.exe".to_string()));

        assert_eq!(
            progress.status(),
            Some(Status {
                step: "extracting".to_string(),
                percent: None,
                message: Some("php.exe".to_string()),
            })
        );
    }

    #[test]
    fn a_cancelled_token_stops_every_clone_at_its_next_check() {
        let (ctx, _) = Ctx::for_test(ServiceManager::new(Vec::new()));
        let progress = ctx.progress(Actor::Ui);
        assert!(progress.check_cancelled("installing PHP").is_ok());

        let token = progress.cancel_token().clone();
        token.cancel();

        let err = progress.check_cancelled("installing PHP").unwrap_err();
        assert!(matches!(&err, AppError::Cancelled(what) if what == "installing PHP"));
        assert_eq!(err.to_string(), "installing PHP was cancelled");
    }

    #[test]
    fn a_token_keeps_the_first_who_cancelled_it() {
        let token = CancelToken::new();
        assert_eq!(token.cancelled_by(), None);

        token.clone().cancel_by(Actor::Ui);
        token.cancel_by(Actor::Mcp {
            client: "Claude".to_string(),
        });

        assert!(token.is_cancelled());
        assert_eq!(token.cancelled_by(), Some(Actor::Ui));
    }

    #[test]
    fn a_claim_is_taken_once() {
        let claim = Claim::new("job-1");
        let (id, token) = claim.take().unwrap();
        assert_eq!(id, "job-1");
        assert!(claim.take().is_none());
        // The token handed out is the claim's own.
        token.cancel();
        assert!(claim.cancel_token().is_cancelled());
    }

    #[test]
    fn a_running_operation_can_be_found_and_stopped_by_id_until_it_ends() {
        let (ctx, sink) = Ctx::for_test(ServiceManager::new(Vec::new()));
        let operations = Operations::new();
        let progress = ctx.progress(Actor::Ui);
        operations.register(&progress);
        let id = progress.operation_id().to_string();

        assert!(operations.cancel(&id, Actor::Ui));
        assert!(progress.check_cancelled("installing").is_err());
        assert_eq!(progress.cancel_token().cancelled_by(), Some(Actor::Ui));

        progress.finish(false);
        assert_eq!(sink.emitted().last().unwrap().0, FINISHED_EVENT);
        drop(progress);
        assert!(operations.get(&id).is_none());
        assert!(!operations.cancel(&id, Actor::Ui));
    }

    #[test]
    fn percent_is_whole_capped_and_unknown_without_a_total() {
        assert_eq!(percent(50, Some(200)), Some(25));
        assert_eq!(percent(300, Some(200)), Some(100));
        assert_eq!(percent(1, None), None);
        assert_eq!(percent(1, Some(0)), None);
    }
}
