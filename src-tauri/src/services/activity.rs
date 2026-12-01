//! What just happened, and who did it: the activity stream.
//!
//! Every change to Rezure's state is recorded here as one [`Entry`],
//! whichever door it came through (the UI, the supervisor, startup, and in
//! v3.9 an AI app over MCP). That's what lets each door learn about the
//! others' changes: the frontend refetches the stores of the entry's
//! [`Domain`] (TahapFND-13), and the MCP server reports other actors'
//! changes to the AI (`changes`, v3.9).
//!
//! The stream lives in memory only, holding the last [`CAPACITY`] entries.
//! It's a feed of recent changes, not an audit log, and nothing in it is
//! sent anywhere but Rezure's own frontend.
//!
//! Record through [`Ctx::record_activity`](crate::services::ctx::Ctx::record_activity),
//! which also emits each entry to the frontend as [`NEW_EVENT`].

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tokio::sync::watch;

use crate::utils::sync::lock;

/// Emitted with each new [`Entry`] as its payload.
pub const NEW_EVENT: &str = "activity://new";

/// How many entries are kept. The oldest is dropped past that.
pub const CAPACITY: usize = 500;

/// Who asked for a change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Actor {
    /// The user, from Rezure's own window.
    Ui,
    /// The watchdog bringing a crashed service back (`services::supervisor`).
    Supervisor,
    /// Rezure itself while it opens: restoring versions, syncing vhosts,
    /// starting the services marked to start on launch.
    Startup,
    /// An AI app connected over MCP (v3.9), named as it introduced itself.
    Mcp { client: String },
}

/// Which part of Rezure a change touched, so a listener knows what to
/// refresh. Each maps to the frontend store(s) that show it (TahapFND-13).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Domain {
    Services,
    Php,
    Node,
    Postgres,
    Composer,
    Projects,
    DevServers,
    DbProfiles,
    Connections,
    Databases,
    Settings,
    Hosts,
    Share,
    LocalDb,
    /// A support ticket was sent. Nothing on screen depends on it; it's in
    /// the stream so who sent one (the user, or an AI app) is on record.
    Support,
}

/// How a change went.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum Outcome {
    /// It happened: an action that worked, or a fact noticed (a crash).
    Done,
    /// It was attempted and failed, with the error's message.
    Failed { message: String },
}

/// A change to record: everything an [`Entry`] holds except what the stream
/// assigns itself (its number and time).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub actor: Actor,
    pub domain: Domain,
    /// What was done, as a short verb: `start`, `restart`, `crashed`.
    pub action: String,
    /// What it was done to: a service id, a project id, a version.
    pub target: String,
    pub outcome: Outcome,
    /// Anything worth adding in words ("restarting in 2s").
    pub detail: Option<String>,
}

impl Change {
    /// A change that went through. Mark a failure with [`Change::failed`].
    pub fn new(
        actor: Actor,
        domain: Domain,
        action: impl Into<String>,
        target: impl Into<String>,
    ) -> Self {
        Self {
            actor,
            domain,
            action: action.into(),
            target: target.into(),
            outcome: Outcome::Done,
            detail: None,
        }
    }

    /// The same change, failed with `message`.
    pub fn failed(mut self, message: impl Into<String>) -> Self {
        self.outcome = Outcome::Failed {
            message: message.into(),
        };
        self
    }

    /// The same change, with `detail` added.
    pub fn detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }
}

/// One recorded change, as kept in the stream and sent to the frontend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    /// Its place in the stream: 1 for the first entry since Rezure opened,
    /// one more for each after. The exact cursor for [`Activity::after`].
    pub seq: u64,
    /// When it was recorded, in milliseconds since the Unix epoch. Never
    /// earlier than the entry before it, even if the clock was set back.
    pub at: u64,
    pub actor: Actor,
    pub domain: Domain,
    pub action: String,
    pub target: String,
    pub outcome: Outcome,
    pub detail: Option<String>,
}

/// The activity stream.
///
/// A cheap handle like the rest of [`Ctx`](crate::services::ctx::Ctx): every
/// clone records to and reads from the same stream. Tauri manages one, set
/// up before anything that records.
#[derive(Clone)]
pub struct Activity {
    inner: Arc<Mutex<Stream>>,
    /// The last entry's [`Entry::seq`], for whoever waits for the next one
    /// ([`Activity::subscribe`]): the MCP server's status updates.
    newest: watch::Sender<u64>,
}

struct Stream {
    entries: VecDeque<Entry>,
    capacity: usize,
    last_seq: u64,
    last_at: u64,
}

impl Default for Activity {
    fn default() -> Self {
        Self::new()
    }
}

impl Activity {
    /// An empty stream keeping the last [`CAPACITY`] entries.
    pub fn new() -> Self {
        Self::with_capacity(CAPACITY)
    }

    fn with_capacity(capacity: usize) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Stream {
                entries: VecDeque::with_capacity(capacity),
                capacity,
                last_seq: 0,
                last_at: 0,
            })),
            newest: watch::Sender::new(0),
        }
    }

    /// Records `change` now and returns the entry it became.
    pub fn record(&self, change: Change) -> Entry {
        self.record_at(change, now_ms())
    }

    /// Records `change` as of `at` (milliseconds since the Unix epoch), or
    /// as of the previous entry if `at` is earlier than that.
    fn record_at(&self, change: Change, at: u64) -> Entry {
        let mut stream = lock(&self.inner);
        stream.last_seq += 1;
        stream.last_at = stream.last_at.max(at);
        let entry = Entry {
            seq: stream.last_seq,
            at: stream.last_at,
            actor: change.actor,
            domain: change.domain,
            action: change.action,
            target: change.target,
            outcome: change.outcome,
            detail: change.detail,
        };
        if stream.entries.len() == stream.capacity {
            stream.entries.pop_front();
        }
        stream.entries.push_back(entry.clone());
        // Under the stream's lock, so the numbers sent never go backwards.
        self.newest.send_replace(entry.seq);
        entry
    }

    /// The last entry's [`Entry::seq`]: `0` before the first. A cursor
    /// taken now, for [`Activity::after`] to give only what comes next.
    pub fn last_seq(&self) -> u64 {
        lock(&self.inner).last_seq
    }

    /// Wakes whoever holds it each time an entry is recorded, with the
    /// newest [`Entry::seq`]. Several entries in a row may wake it once.
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.newest.subscribe()
    }

    /// Every entry still kept that was recorded after `at` (milliseconds
    /// since the Unix epoch), oldest first.
    ///
    /// Entries recorded in the same millisecond share a time, so a caller
    /// polling repeatedly should keep the last [`Entry::seq`] it saw and use
    /// [`Activity::after`] instead.
    pub fn since(&self, at: u64) -> Vec<Entry> {
        lock(&self.inner)
            .entries
            .iter()
            .filter(|entry| entry.at > at)
            .cloned()
            .collect()
    }

    /// Every entry still kept that comes after entry `seq`, oldest first.
    /// `0` gives them all.
    pub fn after(&self, seq: u64) -> Vec<Entry> {
        lock(&self.inner)
            .entries
            .iter()
            .filter(|entry| entry.seq > seq)
            .cloned()
            .collect()
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn change(target: &str) -> Change {
        Change::new(Actor::Ui, Domain::Services, "start", target)
    }

    fn targets(entries: &[Entry]) -> Vec<&str> {
        entries.iter().map(|entry| entry.target.as_str()).collect()
    }

    #[test]
    fn since_returns_only_what_came_after_the_time_oldest_first() {
        let activity = Activity::new();
        activity.record_at(change("nginx"), 1_000);
        activity.record_at(change("php"), 2_000);
        activity.record_at(change("mariadb"), 3_000);

        assert_eq!(targets(&activity.since(0)), ["nginx", "php", "mariadb"]);
        assert_eq!(targets(&activity.since(1_000)), ["php", "mariadb"]);
        assert_eq!(targets(&activity.since(2_500)), ["mariadb"]);
        assert!(activity.since(3_000).is_empty());
    }

    #[test]
    fn a_clock_set_back_never_makes_an_entry_older_than_the_last() {
        let activity = Activity::new();
        activity.record_at(change("nginx"), 5_000);
        let late = activity.record_at(change("php"), 4_000);

        assert_eq!(late.at, 5_000);
        assert_eq!(targets(&activity.since(4_500)), ["nginx", "php"]);
    }

    /// Two entries in the same millisecond: `since` can't tell them apart,
    /// `after` can.
    #[test]
    fn after_is_an_exact_cursor_where_since_is_not() {
        let activity = Activity::new();
        let first = activity.record_at(change("nginx"), 1_000);
        activity.record_at(change("php"), 1_000);

        assert!(activity.since(first.at).is_empty());
        assert_eq!(targets(&activity.after(first.seq)), ["php"]);
        assert_eq!(targets(&activity.after(0)), ["nginx", "php"]);
    }

    #[test]
    fn the_stream_keeps_only_the_newest_entries() {
        let activity = Activity::with_capacity(2);
        for (i, target) in ["nginx", "php", "mariadb"].iter().enumerate() {
            activity.record_at(change(target), i as u64);
        }

        assert_eq!(targets(&activity.after(0)), ["php", "mariadb"]);
        // Numbering carries on past what was dropped.
        assert_eq!(activity.after(0)[1].seq, 3);
    }

    #[test]
    fn last_seq_is_a_cursor_for_what_comes_next() {
        let activity = Activity::new();
        assert_eq!(activity.last_seq(), 0);
        activity.record(change("nginx"));
        let cursor = activity.last_seq();
        activity.record(change("php"));

        assert_eq!(cursor, 1);
        assert_eq!(targets(&activity.after(cursor)), ["php"]);
    }

    #[test]
    fn a_subscriber_hears_of_each_new_entry() {
        let activity = Activity::new();
        let mut newest = activity.subscribe();
        assert!(!newest.has_changed().unwrap());

        activity.record(change("nginx"));
        activity.record(change("php"));

        assert!(newest.has_changed().unwrap());
        assert_eq!(*newest.borrow_and_update(), 2);
    }

    #[test]
    fn clones_share_one_stream() {
        let activity = Activity::new();
        activity.clone().record(change("nginx"));
        assert_eq!(targets(&activity.after(0)), ["nginx"]);
    }

    /// The payload of `activity://new`, as the frontend will read it.
    #[test]
    fn an_entry_serializes_for_the_frontend() {
        let activity = Activity::new();
        let entry = activity.record_at(
            Change::new(
                Actor::Mcp {
                    client: "Claude Desktop".to_string(),
                },
                Domain::DevServers,
                "restart",
                "dev-shop",
            )
            .failed("port 5173 is in use")
            .detail("second attempt"),
            1_000,
        );

        assert_eq!(
            serde_json::to_value(&entry).unwrap(),
            json!({
                "seq": 1,
                "at": 1_000,
                "actor": { "kind": "mcp", "client": "Claude Desktop" },
                "domain": "devServers",
                "action": "restart",
                "target": "dev-shop",
                "outcome": { "status": "failed", "message": "port 5173 is in use" },
                "detail": "second attempt",
            })
        );
        assert_eq!(
            serde_json::to_value(Actor::Supervisor).unwrap(),
            json!({ "kind": "supervisor" })
        );
        assert_eq!(
            serde_json::to_value(Outcome::Done).unwrap(),
            json!({ "status": "done" })
        );
    }
}
