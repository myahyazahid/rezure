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

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde::Serialize;
use serde_json::Value;

use crate::services::activity::Actor;
use crate::services::ctx::EventSink;
use crate::utils::error::AppError;
use crate::utils::sync::lock;

/// Asks an operation to stop. Clones share one flag: whoever holds a clone
/// can cancel, and the operation sees it at its next check.
#[derive(Debug, Clone, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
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
        Self {
            inner: Arc::new(Inner {
                operation_id: uuid::Uuid::new_v4().to_string(),
                actor,
                cancel: CancelToken::new(),
                events,
                status: Mutex::new(None),
            }),
        }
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
    fn percent_is_whole_capped_and_unknown_without_a_total() {
        assert_eq!(percent(50, Some(200)), Some(25));
        assert_eq!(percent(300, Some(200)), Some(100));
        assert_eq!(percent(1, None), None);
        assert_eq!(percent(1, Some(0)), None);
    }
}
