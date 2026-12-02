//! The context every action function in `services/` takes: [`Ctx`].
//!
//! An action (starting a service, switching the active PHP, linking a
//! project) used to reach Rezure's state through Tauri's `State` and an
//! `AppHandle`, which ties it to a command: nothing else (startup, the
//! supervisor, a unit test, the MCP server in v3.9) could run it the same
//! way. `Ctx` carries that state instead, so each action is one function
//! every caller shares.
//!
//! It's built to be carried anywhere:
//!
//! - **Cheap to clone, `Send + 'static`.** Each field is a handle, an `Arc`
//!   inside, onto the same state Tauri manages. A clone can move into
//!   `spawn_blocking` or a long-lived task and still sees every change.
//! - **No Tauri runtime needed.** What only exists in the running app
//!   (events to the frontend, the telemetry queue) goes through an
//!   [`EventSink`]. In the app that's the `AppHandle`; [`Ctx::for_test`]
//!   puts a [`RecordingSink`] there instead, which keeps everything for the
//!   test to inspect.
//!
//! Commands and startup build one with [`Ctx::from_app`]. See TahapFND-02
//! in `docs/v3/rezure-app-v3.8-phases-tasks.md` for the alternatives this
//! replaced, and why.

use std::sync::Arc;

use serde::Serialize;
use serde_json::Value;
use tauri::{AppHandle, Emitter, Manager};

use crate::config::settings::SettingsState;
use crate::db::DbState;
use crate::services::activity::{self, Activity, Change, Entry};
use crate::services::logs::Logs;
use crate::services::mcp;
use crate::services::ops_lock::OpsLock;
use crate::services::progress::{Claim, Operations, Progress};
use crate::services::projects::{Hosting, Nginx};
use crate::services::settings::{AppAutostart, Autostart};
use crate::services::telemetry::{self, Payload};
use crate::services::ServiceManager;
use crate::utils::error::AppError;

#[cfg(test)]
pub use testing::{RecordedTelemetry, RecordingSink};

/// Where an action's output to the world outside Rezure's state goes:
/// events for the frontend, and telemetry.
pub trait EventSink: Send + Sync {
    /// Sends `event` to the frontend.
    fn emit(&self, event: &str, payload: Value);

    /// Queues a telemetry event. Best-effort: a failure is the sink's to
    /// log, since recording an action must never fail the action.
    fn record_telemetry(&self, event_type: &str, event_name: Option<&str>, payload: Payload);

    /// Asks for the user's attention: Rezure's window brought forward (out
    /// of the tray if need be) and a Windows notification saying why — for
    /// an MCP approval only Rezure's dialog can ask. Best-effort; nothing
    /// by default (a test's sink).
    fn ask_attention(&self, _title: &str, _body: &str) {}
}

/// The running app's sink: Tauri's events, and the telemetry queue in
/// SQLite.
struct AppSink(AppHandle);

impl EventSink for AppSink {
    fn emit(&self, event: &str, payload: Value) {
        if let Err(err) = self.0.emit(event, payload) {
            log::warn!("could not emit {event}: {err}");
        }
    }

    fn record_telemetry(&self, event_type: &str, event_name: Option<&str>, payload: Payload) {
        telemetry::record(&self.0, event_type, event_name, payload.build());
    }

    fn ask_attention(&self, title: &str, body: &str) {
        use tauri::Manager;
        use tauri_plugin_notification::NotificationExt;
        if let Some(window) = self.0.get_webview_window("main") {
            let _ = window.show();
            let _ = window.unminimize();
            let _ = window.set_focus();
        }
        if let Err(err) = self
            .0
            .notification()
            .builder()
            .title(title)
            .body(body)
            .show()
        {
            log::warn!("could not show a notification: {err}");
        }
    }
}

/// The state an action function works on, and where it reports to.
#[derive(Clone)]
pub struct Ctx {
    /// Every registered service.
    pub services: ServiceManager,
    /// The settings, as loaded at startup and changed since.
    pub settings: SettingsState,
    /// What changed recently, and who changed it. Record to it through
    /// [`Ctx::record_activity`], which tells the frontend too.
    pub activity: Activity,
    /// The resource locks: take the keys an action needs here, once, at its
    /// edge — see `services::ops_lock`.
    pub ops: OpsLock,
    /// Every service's recent output, per source — see `services::logs`.
    pub logs: Logs,
    /// Where project actions scan, write vhosts and reload nginx — see
    /// `services::projects::Hosting`.
    pub hosting: Arc<dyn Hosting>,
    /// Starting Rezure with Windows — see `services::settings::Autostart`.
    pub autostart: Arc<dyn Autostart>,
    /// The MCP access level as the running server follows it — see
    /// `services::mcp::Signal`.
    pub mcp: mcp::Signal,
    /// Every long operation still running — see `services::progress::Operations`.
    pub operations: Operations,
    /// An id (and cancel token) reserved for the next operation started
    /// through this context: set by an MCP job on its own clone, see
    /// [`Ctx::claiming`]. `None` everywhere else.
    claim: Option<Claim>,
    /// `None` when the project database couldn't be opened at startup. Read
    /// it through [`Ctx::db`], which says so.
    db: Option<DbState>,
    events: Arc<dyn EventSink>,
}

impl Ctx {
    /// The context for the running app, from the state `setup()` put in
    /// place.
    ///
    /// Fails only while `setup()` is still running, before the services,
    /// the settings, the activity stream, the resource locks or the log
    /// buffers are registered, which no command can hit. A project
    /// database that couldn't be opened is no failure here: Rezure keeps
    /// running without it, and only what needs it fails, through
    /// [`Ctx::db`].
    pub fn from_app(app: &AppHandle) -> Result<Self, AppError> {
        let services = app
            .try_state::<ServiceManager>()
            .ok_or_else(|| AppError::NotReady("the service list".to_string()))?
            .inner()
            .clone();
        let settings = app
            .try_state::<SettingsState>()
            .ok_or_else(|| AppError::NotReady("the settings".to_string()))?
            .inner()
            .clone();
        let activity = app
            .try_state::<Activity>()
            .ok_or_else(|| AppError::NotReady("the activity stream".to_string()))?
            .inner()
            .clone();
        let ops = app
            .try_state::<OpsLock>()
            .ok_or_else(|| AppError::NotReady("the resource locks".to_string()))?
            .inner()
            .clone();
        let logs = app
            .try_state::<Logs>()
            .ok_or_else(|| AppError::NotReady("the log buffers".to_string()))?
            .inner()
            .clone();
        let mcp = app
            .try_state::<mcp::Signal>()
            .ok_or_else(|| AppError::NotReady("the MCP access level".to_string()))?
            .inner()
            .clone();
        let operations = app
            .try_state::<Operations>()
            .ok_or_else(|| AppError::NotReady("the operation list".to_string()))?
            .inner()
            .clone();
        let db = app.try_state::<DbState>().map(|db| db.inner().clone());
        Ok(Self {
            services,
            settings,
            activity,
            ops,
            logs,
            hosting: Arc::new(Nginx),
            autostart: Arc::new(AppAutostart(app.clone())),
            mcp,
            operations,
            claim: None,
            db,
            events: Arc::new(AppSink(app.clone())),
        })
    }

    /// The project database, or why there isn't one: `db::init` failed at
    /// startup (the log says why) and Rezure carried on without it.
    pub fn db(&self) -> Result<&DbState, AppError> {
        self.db.as_ref().ok_or_else(|| {
            AppError::Database(
                "the project database couldn't be opened when Rezure started - see the log"
                    .to_string(),
            )
        })
    }

    /// Sends `event` to the frontend. A payload that can't be serialized is
    /// logged and dropped: an event only notifies, and losing one must not
    /// fail the action that sent it.
    pub fn emit<P: Serialize + ?Sized>(&self, event: &str, payload: &P) {
        match serde_json::to_value(payload) {
            Ok(value) => self.events.emit(event, value),
            Err(err) => log::warn!("could not serialize the {event} event: {err}"),
        }
    }

    /// Brings Rezure's window forward with a notification — see
    /// [`EventSink::ask_attention`].
    pub fn ask_attention(&self, title: &str, body: &str) {
        self.events.ask_attention(title, body);
    }

    /// A new long operation by `actor`, reporting through this context's
    /// sink — see `services::progress`. Listed in [`Ctx::operations`] while
    /// it runs. The first one made through a [`Ctx::claiming`] context takes
    /// the claim's id and cancel token.
    pub fn progress(&self, actor: activity::Actor) -> Progress {
        let events = Arc::clone(&self.events);
        let progress = match self.claim.as_ref().and_then(Claim::take) {
            Some((id, cancel)) => Progress::with_parts(events, actor, id, cancel),
            None => Progress::new(events, actor),
        };
        self.operations.register(&progress);
        progress
    }

    /// The same context, with `claim` reserved for the next operation
    /// started through it — how an MCP job ties itself to the operation the
    /// action it runs will start.
    pub fn claiming(&self, claim: Claim) -> Self {
        let mut ctx = self.clone();
        ctx.claim = Some(claim);
        ctx
    }

    /// Records `change` in the activity stream and sends the entry it
    /// became to the frontend as `activity://new`.
    pub fn record_activity(&self, change: Change) -> Entry {
        let entry = self.activity.record(change);
        self.emit(activity::NEW_EVENT, &entry);
        entry
    }

    /// Queues a telemetry event for something `actor` did.
    /// `docs/telemetry-contract.md` lists what may be sent. Best-effort, and
    /// in the app a no-op while usage sharing is off.
    ///
    /// Who counts is decided here, once: the user's actions as they are, an
    /// AI app's over MCP with `"source": "mcp"` added to the payload
    /// ([`Payload::FromMcp`], since v3.9), and Rezure's own (startup, the
    /// supervisor) not at all.
    ///
    /// Takes the database lock in the app, so never call it while holding
    /// that lock.
    pub fn record_telemetry(
        &self,
        actor: &activity::Actor,
        event_type: &str,
        event_name: Option<&str>,
        payload: Payload,
    ) {
        let payload = match actor {
            activity::Actor::Ui => payload,
            activity::Actor::Mcp { .. } => Payload::FromMcp(Box::new(payload)),
            activity::Actor::Startup | activity::Actor::Supervisor => return,
        };
        self.events
            .record_telemetry(event_type, event_name, payload);
    }

    /// Queues an `error.report` for a failed `action` on `service_id` by
    /// `actor`, counted as [`Ctx::record_telemetry`] says. Like
    /// `telemetry::record_error`, it carries the error's kind
    /// (`AppError::code`), never its message.
    ///
    /// An AI app finding a service busy isn't reported: it's turned away at
    /// once while anyone else holds the service (`lifecycle::mode_for`),
    /// which is the app being told to wait, not Rezure failing. The user
    /// only gets `ServiceBusy` after waiting 16 minutes, so theirs still is.
    pub fn record_error(
        &self,
        actor: &activity::Actor,
        err: &AppError,
        action: &str,
        service_id: &str,
    ) {
        if matches!(actor, activity::Actor::Mcp { .. })
            && matches!(err, AppError::ServiceBusy { .. })
        {
            return;
        }
        self.record_telemetry(
            actor,
            "error.report",
            Some(err.code()),
            Payload::Json(telemetry::error_context(action, service_id)),
        );
    }
}

#[cfg(test)]
mod testing {
    use std::sync::{Arc, Mutex};

    use serde_json::Value;

    use super::{Ctx, EventSink};
    use crate::config::settings::{Settings, SettingsState};
    use crate::db::{self, DbState};
    use crate::services::activity::Activity;
    use crate::services::logs::Logs;
    use crate::services::mcp;
    use crate::services::ops_lock::OpsLock;
    use crate::services::progress::Operations;
    use crate::services::projects::{FakeHosting, Hosting};
    use crate::services::settings::{Autostart, FakeAutostart};
    use crate::services::telemetry::Payload;
    use crate::services::ServiceManager;
    use crate::utils::sync::lock;

    /// A telemetry event as [`RecordingSink`] kept it.
    #[derive(Debug, Clone)]
    pub struct RecordedTelemetry {
        pub event_type: String,
        pub event_name: Option<String>,
        pub payload: Payload,
    }

    /// The sink [`Ctx::for_test`] uses. Keeps every event and telemetry
    /// call, in order, for the test to inspect, and sends nothing anywhere.
    #[derive(Default)]
    pub struct RecordingSink {
        emitted: Mutex<Vec<(String, Value)>>,
        telemetry: Mutex<Vec<RecordedTelemetry>>,
    }

    impl RecordingSink {
        /// Every event sent to the frontend, as `(name, payload)`.
        pub fn emitted(&self) -> Vec<(String, Value)> {
            lock(&self.emitted).clone()
        }

        /// Every telemetry event recorded, whatever the opt-in setting:
        /// that check belongs to the app's queue, not to the action.
        pub fn telemetry(&self) -> Vec<RecordedTelemetry> {
            lock(&self.telemetry).clone()
        }
    }

    impl EventSink for RecordingSink {
        fn emit(&self, event: &str, payload: Value) {
            lock(&self.emitted).push((event.to_string(), payload));
        }

        fn record_telemetry(&self, event_type: &str, event_name: Option<&str>, payload: Payload) {
            lock(&self.telemetry).push(RecordedTelemetry {
                event_type: event_type.to_string(),
                event_name: event_name.map(str::to_string),
                payload,
            });
        }
    }

    impl Ctx {
        /// A context for a unit test: `services`, default settings that are
        /// never saved, an empty activity stream, free resource locks, empty
        /// log buffers, a [`FakeHosting`] with no
        /// projects (swap it with [`Ctx::with_hosting`]), a fresh
        /// in-memory project database with every migration applied, and a
        /// [`RecordingSink`], returned alongside to inspect what was sent.
        /// Touches nothing on disk.
        pub fn for_test(services: ServiceManager) -> (Self, Arc<RecordingSink>) {
            let sink = Arc::new(RecordingSink::default());
            let ctx = Self {
                services,
                settings: SettingsState::in_memory(Settings::default()),
                activity: Activity::new(),
                ops: OpsLock::new(),
                logs: Logs::new(),
                hosting: Arc::new(FakeHosting::default()),
                autostart: Arc::new(FakeAutostart::default()),
                mcp: mcp::Signal::new(mcp::Level::Off),
                operations: Operations::new(),
                claim: None,
                db: Some(DbState::new(db::init_migrations_for_test())),
                events: sink.clone(),
            };
            (ctx, sink)
        }

        /// The same context with `hosting` in place of its [`FakeHosting`].
        pub fn with_hosting(mut self, hosting: Arc<dyn Hosting>) -> Self {
            self.hosting = hosting;
            self
        }

        /// The same context with `autostart` in place of its
        /// [`FakeAutostart`].
        pub fn with_autostart(mut self, autostart: Arc<dyn Autostart>) -> Self {
            self.autostart = autostart;
            self
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::utils::sync::lock;

    /// What TahapFND-02 asks of a `Ctx`: clonable, and free to move to any
    /// thread for as long as it likes.
    fn assert_carryable<T: Clone + Send + Sync + 'static>() {}

    #[test]
    fn a_context_can_be_carried_to_another_thread() {
        assert_carryable::<Ctx>();

        let (ctx, sink) = Ctx::for_test(ServiceManager::new(Vec::new()));
        let moved = ctx.clone();
        std::thread::spawn(move || moved.emit("test://ping", &json!({ "n": 1 })))
            .join()
            .unwrap();

        assert_eq!(
            sink.emitted(),
            vec![("test://ping".to_string(), json!({ "n": 1 }))]
        );
    }

    #[test]
    fn clones_share_the_same_state() {
        let (ctx, _) = Ctx::for_test(ServiceManager::new(Vec::new()));
        let clone = ctx.clone();

        lock(&clone.settings.0).share_usage_data = false;
        assert!(!lock(&ctx.settings.0).share_usage_data);
        assert!(Arc::ptr_eq(&ctx.db().unwrap().0, &clone.db().unwrap().0));
    }

    #[test]
    fn an_error_report_carries_the_kind_never_the_message() {
        let (ctx, sink) = Ctx::for_test(ServiceManager::new(Vec::new()));
        let err = AppError::Io(r"C:\Users\someone\client-acme\nginx.conf".to_string());

        ctx.record_error(&activity::Actor::Ui, &err, "service.start", "nginx");

        let recorded = sink.telemetry();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].event_type, "error.report");
        assert_eq!(recorded[0].event_name.as_deref(), Some("Io"));
        assert!(matches!(
            &recorded[0].payload,
            Payload::Json(payload)
                if *payload == json!({ "action": "service.start", "service": "nginx" })
        ));
    }

    #[test]
    fn recorded_activity_is_kept_and_sent_to_the_frontend() {
        let (ctx, sink) = Ctx::for_test(ServiceManager::new(Vec::new()));

        let entry = ctx.record_activity(Change::new(
            activity::Actor::Supervisor,
            activity::Domain::Services,
            "restart",
            "php",
        ));

        assert_eq!(ctx.activity.after(0), vec![entry.clone()]);
        assert_eq!(
            sink.emitted(),
            vec![(
                activity::NEW_EVENT.to_string(),
                serde_json::to_value(&entry).unwrap()
            )]
        );
    }

    #[test]
    fn without_the_database_only_what_needs_it_fails() {
        let (mut ctx, _) = Ctx::for_test(ServiceManager::new(Vec::new()));
        ctx.db = None;

        let Err(err) = ctx.db() else {
            panic!("a context without the database handed one out");
        };
        assert!(matches!(err, AppError::Database(_)), "got {err:?}");
        assert!(err.to_string().contains("couldn't be opened"));
        assert!(ctx.services.list().is_empty());
    }
}
