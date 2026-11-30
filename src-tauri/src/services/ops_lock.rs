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

use std::collections::{BTreeSet, HashMap};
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
fn being(operation: &str) -> String {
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
