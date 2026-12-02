//! What others changed, told to the AI app (TahapMCP-07), so it doesn't act
//! on what it saw a minute ago.
//!
//! Three ways, all from the activity stream (TahapFND-03):
//!
//! - **`changes` on every tool result**: what the user, Rezure's supervisor,
//!   Rezure itself or another AI app changed since this session's previous
//!   call ([`Cursor`]). The most reliable of the three, since it lands in
//!   the model's context whether the app supports anything else or not.
//! - **`rezure://status` updates**, for an app subscribed to it: a nudge
//!   when the stream records something that changes the status, gathered
//!   over a short window ([`StatusWatch`]).
//! - **What the AI app reads when it's in someone's way**: a busy resource
//!   says who has it and since when, in words meant for the AI app
//!   ([`error_message`]).
//!
//! A job the user stopped or overtook reads `interrupted_by_user` (`jobs`).

use std::collections::BTreeMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tokio::sync::watch;

use crate::services::activity::{Activity, Actor, Domain, Entry, Outcome};
use crate::services::ops_lock::{actor_label, being};
use crate::utils::error::AppError;
use crate::utils::sync::lock;

/// How many changes one result lists. Older ones are only counted.
pub const MAX_LISTED: usize = 20;

/// How long a status update waits for more changes before it's sent, so a
/// burst (Start all, a switch that restarts PHP) is one update.
pub const STATUS_WINDOW: Duration = Duration::from_millis(750);

/// Who did something, in words for the AI app.
pub fn who(actor: &Actor) -> String {
    match actor {
        Actor::Ui => "the user, in Rezure".to_string(),
        Actor::Supervisor => "Rezure's supervisor (automatic restart after a crash)".to_string(),
        Actor::Startup => "Rezure, while it was starting up".to_string(),
        Actor::Mcp { client } => format!("{client} (another AI app, over MCP)"),
    }
}

/// One session's place in the activity stream: the last entry it was told
/// about, or that was there when it connected.
pub struct Cursor(std::sync::Mutex<u64>);

impl Cursor {
    /// A cursor at the stream's end: a new session hears of what comes
    /// after it connected, not of everything before.
    pub fn at_end(activity: &Activity) -> Self {
        Self(std::sync::Mutex::new(activity.last_seq()))
    }

    /// What actors other than `me` changed since the last time, and moves
    /// past it — everything up to now, `me`'s own entries included, so
    /// nothing is told twice. `None` when there's nothing to tell.
    ///
    /// Taken under the cursor's own lock: two calls of one session at once
    /// never both report the same entry.
    pub fn take(&self, activity: &Activity, me: &Actor) -> Option<Changes> {
        let mut seen = lock(&self.0);
        let entries = activity.after(*seen);
        let first = entries.first()?.seq;
        // Entries recorded after the cursor but already dropped from the
        // stream: there were more than it keeps since the last call.
        let lost = first.saturating_sub(*seen + 1);
        *seen = entries.last().map_or(*seen, |entry| entry.seq);
        drop(seen);
        let others: Vec<Entry> = entries
            .into_iter()
            .filter(|entry| entry.actor != *me)
            .collect();
        summarize(&others, lost, now_ms())
    }
}

/// The `changes` a result carries. Empty (the default) when nothing
/// changed: still sent, so the AI app knows it was checked.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Changes {
    /// The newest [`MAX_LISTED`] changes, oldest first.
    pub items: Vec<Reported>,
    /// What wasn't listed, counted: "14 earlier changes not listed: 9 by
    /// …, 5 by …".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub earlier: Option<String>,
}

/// One change, as the AI app reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Reported {
    /// The whole of it in one line: "the user, in Rezure: stop mysql (12s
    /// ago)".
    pub text: String,
    pub by: String,
    pub action: String,
    pub target: String,
    pub domain: Domain,
    /// Whether it went through. A failed attempt changed nothing.
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub seconds_ago: u64,
}

impl Changes {
    /// The same as lines of text, for a result that has no structured part
    /// (a tool that failed).
    pub fn as_text(&self) -> String {
        let mut text = String::from("Changed since your last call, by others:");
        if let Some(earlier) = &self.earlier {
            text.push_str("\n- ");
            text.push_str(earlier);
        }
        for item in &self.items {
            text.push_str("\n- ");
            text.push_str(&item.text);
        }
        text
    }
}

/// `others` (oldest first) as [`Changes`]: the newest [`MAX_LISTED`]
/// listed, the rest and the `lost` ones counted. `now` in milliseconds
/// since the Unix epoch.
fn summarize(others: &[Entry], lost: u64, now: u64) -> Option<Changes> {
    if others.is_empty() && lost == 0 {
        return None;
    }
    let split = others.len().saturating_sub(MAX_LISTED);
    let (unlisted, listed) = others.split_at(split);
    let mut parts = Vec::new();
    if !unlisted.is_empty() {
        // By who, in the order they first appear.
        let mut order: Vec<String> = Vec::new();
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        for entry in unlisted {
            let by = who(&entry.actor);
            if !counts.contains_key(&by) {
                order.push(by.clone());
            }
            *counts.entry(by).or_default() += 1;
        }
        let by: Vec<String> = order
            .iter()
            .map(|by| format!("{} by {by}", counts[by]))
            .collect();
        parts.push(format!(
            "{} earlier {} not listed: {}",
            unlisted.len(),
            plural(unlisted.len(), "change", "changes"),
            by.join(", ")
        ));
    }
    if lost > 0 {
        parts.push(format!(
            "{lost} older {} Rezure no longer keeps",
            plural(lost as usize, "change", "changes")
        ));
    }
    Some(Changes {
        items: listed.iter().map(|entry| reported(entry, now)).collect(),
        earlier: (!parts.is_empty()).then(|| parts.join("; ")),
    })
}

fn reported(entry: &Entry, now: u64) -> Reported {
    let by = who(&entry.actor);
    let seconds_ago = now.saturating_sub(entry.at) / 1000;
    let (ok, error) = match &entry.outcome {
        Outcome::Done => (true, None),
        Outcome::Failed { message } => (false, Some(message.clone())),
    };
    let mut text = format!("{by}: {} {}", entry.action, entry.target);
    if let Some(error) = &error {
        text.push_str(&format!(" - failed: {error}"));
    }
    if let Some(detail) = &entry.detail {
        text.push_str(&format!(" ({detail})"));
    }
    text.push_str(&format!(" ({})", ago(seconds_ago)));
    Reported {
        text,
        by,
        action: entry.action.clone(),
        target: entry.target.clone(),
        domain: entry.domain,
        ok,
        error,
        detail: entry.detail.clone(),
        seconds_ago,
    }
}

/// "just now", "12s ago", "3 min ago".
fn ago(seconds: u64) -> String {
    match seconds {
        0 => "just now".to_string(),
        1..=119 => format!("{seconds}s ago"),
        _ => format!("{} min ago", seconds / 60),
    }
}

fn plural<'a>(count: usize, one: &'a str, many: &'a str) -> &'a str {
    if count == 1 {
        one
    } else {
        many
    }
}

/// What the AI app reads when a tool fails with `err`, `me` being the app.
///
/// Most errors read as they are. A busy resource is told in words meant
/// for the AI app: who has it (the user, the supervisor, another app, or
/// another of its own calls), doing what, since when, and what to do.
pub fn error_message(err: &AppError, me: &Actor) -> String {
    match err {
        AppError::ServiceBusy {
            resource,
            operation,
            by,
            since,
        } => busy_message(resource, operation, by, *since, me),
        other => other.to_string(),
    }
}

/// [`AppError::ServiceBusy`] for the AI app. `by` is the holder as
/// `ops_lock::actor_label` wrote it, read back into who that is.
fn busy_message(resource: &str, operation: &str, by: &str, since: u64, me: &Actor) -> String {
    let what = resource_words(resource);
    let doing = being(operation);
    let when = if since == 0 {
        "it just began".to_string()
    } else {
        format!("for {since}s")
    };
    if by == actor_label(me) {
        return format!(
            "{what} is {doing} by another of your own calls ({when}). Wait for it to finish \
             (list_jobs shows your running jobs), then try again."
        );
    }
    let (holder, advice) = if by == actor_label(&Actor::Ui) {
        (who(&Actor::Ui), "Wait for it to finish, or ask the user.")
    } else if by == actor_label(&Actor::Supervisor) {
        (
            who(&Actor::Supervisor),
            "It's bringing it back after a crash: wait a few seconds and check again.",
        )
    } else if by == actor_label(&Actor::Startup) {
        (
            who(&Actor::Startup),
            "Wait a few seconds for Rezure to finish starting, then try again.",
        )
    } else {
        let holder = match by.strip_suffix(", over MCP") {
            Some(client) => who(&Actor::Mcp {
                client: client.to_string(),
            }),
            None => by.to_string(),
        };
        (holder, "Wait for it to finish, or ask the user.")
    };
    format!("{what} is {doing} by {holder} ({when}). Nothing was changed. {advice}")
}

/// An `ops_lock` key in words: `install:php@8.4.1` → "php 8.4.1". A service
/// arrives already named (`lifecycle` puts its name in place of the key).
fn resource_words(resource: &str) -> String {
    let Some((kind, rest)) = resource.split_once(':') else {
        return resource.to_string();
    };
    match kind {
        "service" => rest.to_string(),
        "install" => rest.replacen('@', " ", 1),
        "project" => format!("Project {rest}"),
        "runtime" => format!("The active {rest} version"),
        "database" => format!("Database {rest}"),
        _ => resource.to_string(),
    }
}

/// Whether a change under `domain` can change what `rezure://status` says.
pub fn affects_status(domain: Domain) -> bool {
    match domain {
        Domain::Services
        | Domain::Php
        | Domain::Node
        | Domain::Postgres
        | Domain::Composer
        | Domain::DevServers
        | Domain::DbProfiles
        | Domain::Share
        | Domain::LocalDb
        | Domain::Settings => true,
        Domain::Projects
        | Domain::Connections
        | Domain::Databases
        | Domain::Hosts
        | Domain::Support => false,
    }
}

/// Follows the activity stream for one subscriber of `rezure://status`.
pub struct StatusWatch {
    activity: Activity,
    newest: watch::Receiver<u64>,
    seen: u64,
    window: Duration,
}

impl StatusWatch {
    /// From the stream's end: only what's recorded from now on counts.
    pub fn new(activity: &Activity) -> Self {
        Self::with_window(activity, STATUS_WINDOW)
    }

    pub fn with_window(activity: &Activity, window: Duration) -> Self {
        let mut newest = activity.subscribe();
        newest.borrow_and_update();
        Self {
            activity: activity.clone(),
            newest,
            seen: activity.last_seq(),
            window,
        }
    }

    /// Waits for the next change to the status: an entry that
    /// [`affects_status`], then the window, so whatever else is recorded
    /// meanwhile comes with it. `false` once the stream is gone.
    ///
    /// Safe to drop part-way (a `select!` branch that lost): nothing is
    /// marked seen until the window is over, so the next call picks up
    /// where this one was.
    pub async fn changed(&mut self) -> bool {
        loop {
            if self.activity.last_seq() == self.seen && self.newest.changed().await.is_err() {
                return false;
            }
            tokio::time::sleep(self.window).await;
            self.newest.borrow_and_update();
            let entries = self.activity.after(self.seen);
            let affected = entries.iter().any(|entry| affects_status(entry.domain));
            if let Some(last) = entries.last() {
                self.seen = last.seq;
            }
            if affected {
                return true;
            }
        }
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
    use super::*;
    use crate::services::activity::Change;

    fn claude() -> Actor {
        Actor::Mcp {
            client: "Claude Code".to_string(),
        }
    }

    fn cursor() -> Actor {
        Actor::Mcp {
            client: "Cursor".to_string(),
        }
    }

    fn record(activity: &Activity, actor: Actor, action: &str, target: &str) {
        activity.record(Change::new(actor, Domain::Services, action, target));
    }

    fn targets(changes: &Changes) -> Vec<&str> {
        changes
            .items
            .iter()
            .map(|item| item.target.as_str())
            .collect()
    }

    #[test]
    fn only_what_others_did_is_reported() {
        let activity = Activity::new();
        let seen = Cursor::at_end(&activity);
        record(&activity, claude(), "start", "nginx");
        record(&activity, Actor::Ui, "stop", "mysql");
        record(&activity, Actor::Supervisor, "restart", "php");
        record(&activity, cursor(), "start", "mailpit");

        let changes = seen.take(&activity, &claude()).unwrap();

        assert_eq!(targets(&changes), ["mysql", "php", "mailpit"]);
        assert_eq!(changes.items[0].by, "the user, in Rezure");
        assert!(changes.items[2].by.starts_with("Cursor"));
        assert!(changes.earlier.is_none());
    }

    #[test]
    fn nothing_is_reported_twice_or_from_before_the_session() {
        let activity = Activity::new();
        record(&activity, Actor::Ui, "stop", "before");
        let seen = Cursor::at_end(&activity);
        record(&activity, Actor::Ui, "stop", "mysql");

        assert_eq!(
            targets(&seen.take(&activity, &claude()).unwrap()),
            ["mysql"]
        );
        assert!(seen.take(&activity, &claude()).is_none());

        // Its own entries move the cursor too, silently.
        record(&activity, claude(), "start", "mysql");
        assert!(seen.take(&activity, &claude()).is_none());
        record(&activity, Actor::Ui, "stop", "nginx");
        assert_eq!(
            targets(&seen.take(&activity, &claude()).unwrap()),
            ["nginx"]
        );
    }

    #[test]
    fn past_twenty_the_older_ones_are_counted_by_who() {
        let activity = Activity::new();
        let seen = Cursor::at_end(&activity);
        for i in 0..3 {
            record(&activity, Actor::Supervisor, "restart", &format!("old{i}"));
        }
        for i in 0..2 {
            record(&activity, Actor::Ui, "stop", &format!("old-ui{i}"));
        }
        for i in 0..MAX_LISTED {
            record(&activity, Actor::Ui, "start", &format!("new{i}"));
        }

        let changes = seen.take(&activity, &claude()).unwrap();

        assert_eq!(changes.items.len(), MAX_LISTED);
        assert_eq!(changes.items[0].target, "new0");
        let earlier = changes.earlier.unwrap();
        assert!(
            earlier.starts_with("5 earlier changes not listed: 3 by Rezure's supervisor"),
            "{earlier}"
        );
        assert!(earlier.ends_with("2 by the user, in Rezure"), "{earlier}");
    }

    #[test]
    fn a_failure_reads_as_one_and_says_how_long_ago() {
        let entry = Activity::new().record(
            Change::new(Actor::Ui, Domain::Services, "start", "mysql")
                .failed("port 3306 is in use")
                .detail("second attempt"),
        );

        let item = reported(&entry, entry.at + 12_400);

        assert!(!item.ok);
        assert_eq!(item.seconds_ago, 12);
        assert_eq!(
            item.text,
            "the user, in Rezure: start mysql - failed: port 3306 is in use (second attempt) \
             (12s ago)"
        );
        assert_eq!(ago(0), "just now");
        assert_eq!(ago(300), "5 min ago");
    }

    #[test]
    fn changes_lost_from_the_stream_are_still_counted() {
        let entry = |seq| Entry {
            seq,
            at: 0,
            actor: Actor::Ui,
            domain: Domain::Services,
            action: "stop".to_string(),
            target: "mysql".to_string(),
            outcome: Outcome::Done,
            detail: None,
        };

        let changes = summarize(&[entry(9)], 3, 0).unwrap();

        assert_eq!(changes.items.len(), 1);
        assert_eq!(
            changes.earlier.as_deref(),
            Some("3 older changes Rezure no longer keeps")
        );
        assert!(summarize(&[], 0, 0).is_none());
        assert!(summarize(&[], 1, 0).is_some());
    }

    #[test]
    fn as_text_lists_every_change() {
        let activity = Activity::new();
        let seen = Cursor::at_end(&activity);
        record(&activity, Actor::Ui, "stop", "mysql");

        let text = seen.take(&activity, &claude()).unwrap().as_text();

        assert!(text.starts_with("Changed since your last call, by others:"));
        assert!(text.contains("- the user, in Rezure: stop mysql"), "{text}");
    }

    fn busy(by: &Actor, operation: &str, resource: &str, since: u64) -> AppError {
        AppError::ServiceBusy {
            resource: resource.to_string(),
            operation: operation.to_string(),
            by: actor_label(by),
            since,
        }
    }

    #[test]
    fn a_busy_resource_says_who_has_it_in_words_for_the_ai() {
        let message = error_message(&busy(&Actor::Ui, "stop", "MySQL", 3), &claude());
        assert_eq!(
            message,
            "MySQL is being stopped by the user, in Rezure (for 3s). Nothing was changed. \
             Wait for it to finish, or ask the user."
        );

        let message = error_message(&busy(&cursor(), "start", "Nginx", 0), &claude());
        assert!(
            message.starts_with(
                "Nginx is being started by Cursor (another AI app, over MCP) (it just began)"
            ),
            "{message}"
        );

        let message = error_message(
            &busy(&claude(), "install", "install:php@8.4.1", 9),
            &claude(),
        );
        assert!(
            message.starts_with("php 8.4.1 is being installed by another of your own calls"),
            "{message}"
        );

        let message = error_message(&busy(&Actor::Supervisor, "restart", "PHP", 1), &claude());
        assert!(message.contains("after a crash"), "{message}");

        let other = AppError::Cancelled("installing PHP".to_string());
        assert_eq!(error_message(&other, &claude()), other.to_string());
    }

    #[tokio::test]
    async fn a_burst_of_changes_is_one_status_update() {
        let activity = Activity::new();
        let mut watch = StatusWatch::with_window(&activity, Duration::from_millis(100));
        let recording = {
            let activity = activity.clone();
            tokio::spawn(async move {
                for target in ["nginx", "php", "mysql"] {
                    record(&activity, Actor::Ui, "start", target);
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
        };

        assert!(watch.changed().await);
        recording.await.unwrap();
        // All three came in one window: nothing is left to tell.
        assert!(
            tokio::time::timeout(Duration::from_millis(300), watch.changed())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn a_change_that_doesnt_touch_the_status_sends_no_update() {
        let activity = Activity::new();
        let mut watch = StatusWatch::with_window(&activity, Duration::from_millis(20));
        activity.record(Change::new(
            Actor::Ui,
            Domain::Connections,
            "save",
            "staging",
        ));

        assert!(
            tokio::time::timeout(Duration::from_millis(200), watch.changed())
                .await
                .is_err()
        );
    }
}
