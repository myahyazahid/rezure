//! Locks on shared resources, taken by action functions: `ops_lock`.
//!
//! Until v3.8, what kept two changes to the same thing from overlapping was
//! mostly an accident: a Tauri command that isn't `async` runs on the main
//! thread, so those ran one at a time. Nothing protected the vhost files,
//! the `hosts` file, the PATH junctions or a service's lifecycle from a
//! caller on another thread (the supervisor, a blocking task, and in v3.9
//! the MCP server). [`OpsLock`] makes that protection explicit.
//!
//! The rules (TahapFND-04 in `docs/v3/rezure-app-v3.8-phases-tasks.md`):
//!
//! - **One key per resource**, named as in the table there: `service:<id>`,
//!   `vhosts`, `hosts`, `php_path`, `runtime:<name>`, … Build them with the
//!   helpers below where there is one.
//! - **All at once, at the action function's edge.** [`OpsLock::acquire`]
//!   takes every key an action needs in one step, or none of them, so two
//!   actions can never each hold one key while waiting for the other's:
//!   there is no deadlock to order around. Helpers inside the action assume
//!   the keys are held. The lock isn't reentrant: asking again for a key the
//!   same action holds waits for itself until the timeout.
//! - **Who and what are recorded.** Each held key remembers the operation,
//!   the [`Actor`] and since when, so a caller that finds it busy can say
//!   who has it ([`AppError::ServiceBusy`], [`OpsLock::holder`]).
//! - **Who waited for whom.** A caller that waits for a key someone else
//!   holds, to do something else with it (the user's Stop pressed while an
//!   AI app is starting the service), is noted ([`OpsLock::waits_on`]), so
//!   the holder's caller can learn its work was overtaken: an MCP job reads
//!   `interrupted_by_user`.
//! - **Who's at a service, told to the window.** A service's lifecycle key
//!   taken or released by anyone but the user is sent to the frontend as
//!   [`HELD_EVENT`] (`lifecycle::with_keys`), so the Services page can say
//!   "being restarted by Claude Code, over MCP" while it happens. The
//!   activity entry only arrives once the action is done.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;

use crate::services::activity::Actor;
use crate::utils::error::AppError;
use crate::utils::sync::lock;

/// The key for one service's lifecycle: start, stop, restart, force stop.
pub fn service_key(id: &str) -> String {
    format!("service:{id}")
}

/// Sent when someone other than the user takes a key ([`Held`] with its
/// holder) and again when they release it (without), so the window can show
/// who's at a service while it happens. Replaces v3.8's `service://changed`
/// (TahapMCP-14).
pub const HELD_EVENT: &str = "ops://held";

/// The payload of [`HELD_EVENT`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Held {
    /// The key: `service:mysql`.
    pub key: String,
    /// Who holds it now, or `None` once it's released.
    pub holder: Option<Holder>,
}

/// What to do when a key is already held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Fail at once with [`AppError::ServiceBusy`].
    Try,
    /// Wait for it, up to the given time, then fail the same way.
    Wait(Duration),
}

/// Who holds a key, doing what, since when.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Holder {
    /// What's being done, as a short verb: `start`, `restart`.
    pub operation: String,
    pub actor: Actor,
    /// When it was taken, in milliseconds since the Unix epoch.
    pub since: u64,
    /// The same in words, for the UI: "being restarted by the supervisor".
    pub description: String,
}

impl Holder {
    fn new(operation: &str, actor: Actor) -> Self {
        let description = format!("{} by {}", being(operation), actor_label(&actor));
        Self {
            operation: operation.to_string(),
            actor,
            since: now_ms(),
            description,
        }
    }

    /// Whole seconds it has been held.
    pub fn held_for(&self) -> u64 {
        now_ms().saturating_sub(self.since) / 1000
    }

    /// The error for a caller that found `resource` held by this.
    fn busy(&self, resource: &str) -> AppError {
        AppError::ServiceBusy {
            resource: resource.to_string(),
            operation: self.operation.clone(),
            by: actor_label(&self.actor),
            since: self.held_for(),
        }
    }
}

/// "being started", "being restarted"…, for an operation's verb.
pub fn being(operation: &str) -> String {
    match operation {
        "stop" => "being stopped".to_string(),
        "force_stop" => "being force-stopped".to_string(),
        other => format!("being {}ed", other.trim_end_matches('e')),
    }
}

/// Who an actor is, in a sentence.
pub fn actor_label(actor: &Actor) -> String {
    match actor {
        Actor::Ui => "you, from Rezure".to_string(),
        Actor::Supervisor => "the supervisor (automatic restart after a crash)".to_string(),
        Actor::Startup => "Rezure while it starts up".to_string(),
        Actor::Mcp { client } => format!("{client}, over MCP"),
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

/// The resource locks.
///
/// A cheap handle like the rest of [`Ctx`](crate::services::ctx::Ctx): every
/// clone guards the same keys. Tauri manages one, set up before anything
/// that takes a key.
#[derive(Clone, Default)]
pub struct OpsLock {
    inner: Arc<Shared>,
}

#[derive(Default)]
struct Shared {
    held: Mutex<HashMap<String, Holder>>,
    released: Condvar,
    /// The last [`WAITS_KEPT`] waits for someone else's key.
    waits: Mutex<VecDeque<Wait>>,
}

/// How many [`Wait`]s are kept. The oldest is dropped past that.
const WAITS_KEPT: usize = 100;

/// A caller that had to wait for a key someone else held, to do something
/// else with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wait {
    /// The key: `service:mysql`.
    pub resource: String,
    /// Who held it, doing what, since when.
    pub holder: Holder,
    /// Who waited.
    pub waiter: Actor,
    /// What the waiter came to do: `stop`.
    pub operation: String,
    /// When it started waiting, in milliseconds since the Unix epoch.
    pub at: u64,
}

impl OpsLock {
    pub fn new() -> Self {
        Self::default()
    }

    /// Takes every key in `keys` for `operation` by `actor`, all together,
    /// or fails with [`AppError::ServiceBusy`] naming the first held key and
    /// its holder: at once in [`Mode::Try`], after the timeout in
    /// [`Mode::Wait`]. The keys are released when the returned guard drops.
    pub fn acquire<K: AsRef<str>>(
        &self,
        keys: &[K],
        actor: Actor,
        operation: &str,
        mode: Mode,
    ) -> Result<OpsGuard, AppError> {
        let keys: BTreeSet<String> = keys.iter().map(|k| k.as_ref().to_string()).collect();
        let deadline = match mode {
            Mode::Try => None,
            Mode::Wait(timeout) => Some(Instant::now() + timeout),
        };

        let mut held = lock(&self.inner.held);
        let mut noted = false;
        loop {
            let taken = keys
                .iter()
                .find_map(|key| held.get(key).map(|holder| (key, holder)));
            let Some((key, holder)) = taken else {
                break;
            };
            let Some(deadline) = deadline else {
                return Err(holder.busy(key));
            };
            let now = Instant::now();
            if now >= deadline {
                return Err(holder.busy(key));
            }
            if !noted {
                noted = true;
                self.note_wait(key, holder, &actor, operation);
            }
            held = self.wait(held, deadline - now);
        }

        let holder = Holder::new(operation, actor);
        for key in &keys {
            held.insert(key.clone(), holder.clone());
        }
        Ok(OpsGuard {
            lock: self.clone(),
            keys,
        })
    }

    /// Who holds `key` right now, if anyone.
    pub fn holder(&self, key: &str) -> Option<Holder> {
        lock(&self.inner.held).get(key).cloned()
    }

    /// The waits for a key `holder` took at or after `from` (milliseconds
    /// since the Unix epoch), oldest first: who came to do something else
    /// with what `holder` was holding.
    pub fn waits_on(&self, holder: &Actor, from: u64) -> Vec<Wait> {
        lock(&self.inner.waits)
            .iter()
            .filter(|wait| wait.holder.actor == *holder && wait.holder.since >= from)
            .cloned()
            .collect()
    }

    /// Notes that `waiter` is waiting for `key`, held by `holder`, to do
    /// `operation` — unless it came to do the same thing the holder is
    /// doing (a second Start while one runs overtakes nothing).
    fn note_wait(&self, key: &str, holder: &Holder, waiter: &Actor, operation: &str) {
        if holder.operation == operation || holder.actor == *waiter {
            return;
        }
        let mut waits = lock(&self.inner.waits);
        if waits.len() == WAITS_KEPT {
            waits.pop_front();
        }
        waits.push_back(Wait {
            resource: key.to_string(),
            holder: holder.clone(),
            waiter: waiter.clone(),
            operation: operation.to_string(),
            at: now_ms(),
        });
    }

    /// Waits for any key to be released, or for `timeout`. A waiter woken
    /// by a release of some other key just checks again.
    fn wait<'a>(
        &self,
        held: MutexGuard<'a, HashMap<String, Holder>>,
        timeout: Duration,
    ) -> MutexGuard<'a, HashMap<String, Holder>> {
        match self.inner.released.wait_timeout(held, timeout) {
            Ok((held, _)) => held,
            // The map stays consistent through a panic (every change to it
            // is one insert or remove), so carrying on is safe — see
            // `utils::sync::lock`.
            Err(poisoned) => {
                log::warn!("recovered the ops lock after a panic elsewhere");
                poisoned.into_inner().0
            }
        }
    }

    fn release(&self, keys: &BTreeSet<String>) {
        let mut held = lock(&self.inner.held);
        for key in keys {
            held.remove(key);
        }
        drop(held);
        self.inner.released.notify_all();
    }
}

/// Holds the keys [`OpsLock::acquire`] took, and releases them all when
/// dropped, on every path out of the action, errors and panics included.
#[must_use = "the keys are released as soon as the guard is dropped"]
pub struct OpsGuard {
    lock: OpsLock,
    keys: BTreeSet<String>,
}

impl Drop for OpsGuard {
    fn drop(&mut self) {
        self.lock.release(&self.keys);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Barrier;

    use super::*;

    const WAIT: Mode = Mode::Wait(Duration::from_secs(5));

    #[test]
    fn a_held_key_is_busy_in_try_mode_and_named_with_its_holder() {
        let ops = OpsLock::new();
        let _guard = ops
            .acquire(&["service:php"], Actor::Supervisor, "restart", Mode::Try)
            .unwrap();

        let err = ops
            .acquire(&["service:php"], Actor::Ui, "stop", Mode::Try)
            .err()
            .unwrap();
        match &err {
            AppError::ServiceBusy {
                resource,
                operation,
                by,
                ..
            } => {
                assert_eq!(resource, "service:php");
                assert_eq!(operation, "restart");
                assert!(by.contains("supervisor"), "{by}");
            }
            other => panic!("expected ServiceBusy, got {other:?}"),
        }
        let holder = ops.holder("service:php").unwrap();
        assert_eq!(holder.actor, Actor::Supervisor);
        assert_eq!(
            holder.description,
            "being restarted by the supervisor (automatic restart after a crash)"
        );
    }

    #[test]
    fn other_keys_stay_free_and_a_dropped_guard_frees_its_own() {
        let ops = OpsLock::new();
        let guard = ops
            .acquire(&["service:php", "vhosts"], Actor::Ui, "start", Mode::Try)
            .unwrap();
        assert!(ops
            .acquire(&["service:nginx"], Actor::Ui, "start", Mode::Try)
            .is_ok());

        drop(guard);
        assert!(ops.holder("service:php").is_none());
        assert!(ops.holder("vhosts").is_none());
        assert!(ops
            .acquire(&["vhosts"], Actor::Ui, "sync", Mode::Try)
            .is_ok());
    }

    /// All or nothing: a request for two keys, one of them held, takes
    /// neither.
    #[test]
    fn a_partly_held_request_takes_nothing() {
        let ops = OpsLock::new();
        let _vhosts = ops
            .acquire(&["vhosts"], Actor::Ui, "sync", Mode::Try)
            .unwrap();

        assert!(ops
            .acquire(&["project:shop", "vhosts"], Actor::Ui, "link", Mode::Try)
            .is_err());
        assert!(ops.holder("project:shop").is_none());
    }

    #[test]
    fn wait_mode_takes_the_key_once_it_is_released() {
        let ops = OpsLock::new();
        let guard = ops
            .acquire(&["service:mariadb"], Actor::Ui, "start", Mode::Try)
            .unwrap();

        let waiter = {
            let ops = ops.clone();
            std::thread::spawn(move || {
                ops.acquire(&["service:mariadb"], Actor::Ui, "stop", WAIT)
                    .map(|_| ())
            })
        };
        std::thread::sleep(Duration::from_millis(100));
        drop(guard);

        assert!(waiter.join().unwrap().is_ok());
    }

    #[test]
    fn wait_mode_gives_up_after_its_timeout() {
        let ops = OpsLock::new();
        let _guard = ops
            .acquire(&["service:mariadb"], Actor::Startup, "start", Mode::Try)
            .unwrap();

        let started = Instant::now();
        let err = ops
            .acquire(
                &["service:mariadb"],
                Actor::Ui,
                "stop",
                Mode::Wait(Duration::from_millis(150)),
            )
            .err()
            .unwrap();

        assert!(started.elapsed() >= Duration::from_millis(150));
        assert!(matches!(err, AppError::ServiceBusy { .. }), "{err:?}");
    }

    /// Two actions asking for the same two keys in opposite order, over and
    /// over: with all-or-nothing acquisition neither can hold one key while
    /// waiting on the other, so both always finish.
    #[test]
    fn keys_asked_for_in_any_order_never_deadlock() {
        let ops = OpsLock::new();
        let done = Arc::new(AtomicUsize::new(0));
        let start = Arc::new(Barrier::new(2));
        let threads: Vec<_> = [["vhosts", "hosts"], ["hosts", "vhosts"]]
            .into_iter()
            .map(|keys| {
                let ops = ops.clone();
                let done = Arc::clone(&done);
                let start = Arc::clone(&start);
                std::thread::spawn(move || {
                    start.wait();
                    for _ in 0..200 {
                        let _guard = ops.acquire(&keys, Actor::Ui, "sync", WAIT).unwrap();
                        done.fetch_add(1, Ordering::SeqCst);
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        assert_eq!(done.load(Ordering::SeqCst), 400);
    }

    fn claude() -> Actor {
        Actor::Mcp {
            client: "Claude Code".to_string(),
        }
    }

    /// Waits until a thread is blocked waiting for a key, as `waits_on` or
    /// the holder see it, up to a second.
    fn until(mut done: impl FnMut() -> bool) {
        for _ in 0..100 {
            if done() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// The user's Stop pressed while an AI app starts the service: noted,
    /// with both sides, for the AI app's job to find.
    #[test]
    fn a_wait_to_do_something_else_is_noted_against_the_holder() {
        let ops = OpsLock::new();
        let before = now_ms();
        let guard = ops
            .acquire(&["service:mysql"], claude(), "start", Mode::Try)
            .unwrap();
        let waiter = {
            let ops = ops.clone();
            std::thread::spawn(move || {
                ops.acquire(&["service:mysql"], Actor::Ui, "stop", WAIT)
                    .map(|_| ())
            })
        };
        until(|| !ops.waits_on(&claude(), before).is_empty());
        drop(guard);
        assert!(waiter.join().unwrap().is_ok());

        let waits = ops.waits_on(&claude(), before);
        assert_eq!(waits.len(), 1, "noted once, however often it woke");
        assert_eq!(waits[0].resource, "service:mysql");
        assert_eq!(waits[0].holder.operation, "start");
        assert_eq!(waits[0].waiter, Actor::Ui);
        assert_eq!(waits[0].operation, "stop");
        assert!(ops.waits_on(&Actor::Ui, before).is_empty());
        assert!(ops.waits_on(&claude(), now_ms() + 1_000).is_empty());
    }

    /// A second Start while one runs overtakes nothing.
    #[test]
    fn a_wait_to_do_the_same_thing_is_not_noted() {
        let ops = OpsLock::new();
        let guard = ops
            .acquire(&["service:mysql"], claude(), "start", Mode::Try)
            .unwrap();
        let waiter = {
            let ops = ops.clone();
            std::thread::spawn(move || {
                ops.acquire(&["service:mysql"], Actor::Ui, "start", WAIT)
                    .map(|_| ())
            })
        };
        std::thread::sleep(Duration::from_millis(100));
        drop(guard);
        assert!(waiter.join().unwrap().is_ok());

        assert!(ops.waits_on(&claude(), 0).is_empty());
    }

    #[test]
    fn operations_read_as_what_is_being_done() {
        assert_eq!(being("start"), "being started");
        assert_eq!(being("restart"), "being restarted");
        assert_eq!(being("stop"), "being stopped");
        assert_eq!(being("force_stop"), "being force-stopped");
        assert_eq!(being("recreate"), "being recreated");
        assert_eq!(being("switch"), "being switched");
    }
}
