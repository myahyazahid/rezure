//! Starting and stopping services, as one action function per verb that
//! every caller shares: the Services page, startup, the supervisor and, in
//! v3.9, the MCP server.
//!
//! Each one:
//!
//! - **resolves** the service it's given (an id, or a display name — see
//!   `ServiceManager::resolve`);
//! - holds the service's `service:<id>` key in
//!   [`ops_lock`](crate::services::ops_lock) for its whole length, so two
//!   actions on one service never overlap: a second start waits for the
//!   first instead of returning as if it had started, a stop pressed
//!   mid-start waits for the start to finish and then stops, and a restart
//!   keeps the key from the start of its stop to the end of its start. Who
//!   waits and who's turned away depends on the [`Actor`] — see
//!   [`mode_for`];
//! - records what it did in the activity stream, with who asked;
//! - reports to telemetry what `docs/telemetry-contract.md` says it does.
//!
//! TahapFND-02 to 04 and 07 in `docs/v3/rezure-app-v3.8-phases-tasks.md`.

use std::time::Duration;

use serde::Serialize;

use crate::services::activity::{Actor, Change, Domain};
use crate::services::ctx::Ctx;
use crate::services::ops_lock::{self, Held, Holder, Mode, HELD_EVENT};
use crate::services::telemetry::Payload;
use crate::services::{dev_servers, service_visibility, ServiceHandle, ServiceInfo, ServiceStatus};
use crate::utils::error::AppError;

/// How long a caller that waits (the UI, startup) waits for another action
/// on the same service to finish. Longer than a start can take (a database's
/// readiness wait gives up at 15 minutes, `process::READY_MAX_TIMEOUT`), so
/// a wait only runs out on an action that hung.
pub const WAIT_FOR_SERVICE: Duration = Duration::from_secs(16 * 60);

/// Whether `actor` waits for a busy service or is told it's busy.
///
/// The user clicked a button and expects it done, and startup's own starts
/// should simply happen, so both wait. The supervisor retries on its next
/// tick anyway, and an AI app is better told what's going on (v3.9) than
/// left hanging, so both get [`AppError::ServiceBusy`] at once.
pub fn mode_for(actor: &Actor) -> Mode {
    match actor {
        Actor::Ui | Actor::Startup => Mode::Wait(WAIT_FOR_SERVICE),
        Actor::Supervisor | Actor::Mcp { .. } => Mode::Try,
    }
}

/// Which part of Rezure a change to service `id` shows up in: a project's
/// dev server belongs to its project's Dev servers dialog, everything else
/// to the Services page.
pub fn domain_of(id: &str) -> Domain {
    if dev_servers::is_dev_service(id) {
        Domain::DevServers
    } else {
        Domain::Services
    }
}

/// Runs `action` on `service` holding its `service:<id>` key for
/// `operation`, taken the way [`mode_for`] says for `actor`.
///
/// A change by anyone but the user is announced to the frontend as
/// [`HELD_EVENT`], once for each key when it's taken (with its holder) and
/// again when it's released, so the Services page can say who's at it while
/// it happens (as [`list_visible`] does on a fresh read). The result comes
/// with the activity entry the caller records. The user's own actions need
/// neither: the page is already waiting on them.
pub fn with_service<T>(
    ctx: &Ctx,
    service: &ServiceHandle,
    actor: Actor,
    operation: &str,
    action: impl FnOnce(&ServiceHandle) -> Result<T, AppError>,
) -> Result<T, AppError> {
    with_keys(ctx, service, &[], actor, operation, action)
}

/// [`with_service`], holding `extra` keys too, for an action that touches
/// more than the service itself (`localdb` for LocalDB's instance).
pub fn with_keys<T>(
    ctx: &Ctx,
    service: &ServiceHandle,
    extra: &[&str],
    actor: Actor,
    operation: &str,
    action: impl FnOnce(&ServiceHandle) -> Result<T, AppError>,
) -> Result<T, AppError> {
    let announce = actor != Actor::Ui;
    let mode = mode_for(&actor);
    let mut keys = vec![ops_lock::service_key(service.id())];
    keys.extend(extra.iter().map(|key| key.to_string()));
    let guard = ctx
        .ops
        .acquire(&keys, actor, operation, mode)
        .map_err(|err| name_the_service(err, service))?;
    if announce {
        announce_held(ctx, &keys, true);
    }
    let result = action(service);
    drop(guard);
    if announce {
        announce_held(ctx, &keys, false);
    }
    result
}

/// Tells the window who now holds each of `keys` (as the lock has it), or
/// that they're free again.
fn announce_held(ctx: &Ctx, keys: &[String], taken: bool) {
    for key in keys {
        let holder = if taken { ctx.ops.holder(key) } else { None };
        let held = Held {
            key: key.clone(),
            holder,
        };
        ctx.emit(HELD_EVENT, &held);
    }
}

/// A busy error says the service's name rather than its lock key.
fn name_the_service(err: AppError, service: &ServiceHandle) -> AppError {
    match err {
        AppError::ServiceBusy {
            operation,
            by,
            since,
            ..
        } => AppError::ServiceBusy {
            resource: service.info().name,
            operation,
            by,
            since,
        },
        other => other,
    }
}

/// Records `operation` on service `id` by `actor` in the activity stream,
/// with how it went. An action turned away because the service was busy
/// changed nothing, so it isn't a change to record.
pub fn record<T>(
    ctx: &Ctx,
    actor: Actor,
    domain: Domain,
    operation: &str,
    target: &str,
    result: &Result<T, AppError>,
) {
    let change = Change::new(actor, domain, operation, target);
    let change = match result {
        Ok(_) => change,
        Err(AppError::ServiceBusy { .. }) => return,
        Err(err) => change.failed(err.to_string()),
    };
    ctx.record_activity(change);
}

/// Resolves `query`, runs `operation` on it under its key, and records the
/// outcome. What the four lifecycle verbs share.
fn act(
    ctx: &Ctx,
    query: &str,
    actor: &Actor,
    operation: &str,
    action: impl FnOnce(&ServiceHandle) -> Result<ServiceInfo, AppError>,
) -> Result<(String, Result<ServiceInfo, AppError>), AppError> {
    let service = ctx.services.resolve(query)?;
    let id = service.id().to_string();
    let result = with_service(ctx, &service, actor.clone(), operation, action);
    record(ctx, actor.clone(), domain_of(&id), operation, &id, &result);
    Ok((id, result))
}

/// Starts the service `query` names.
///
/// Blocks for as long as the start takes (a database waits until it accepts
/// connections), and for as long as another action on it does first, so
/// run it off the async runtime.
///
/// Reported to telemetry as `docs/telemetry-contract.md` says: a
/// `service.start` event with the stack it came up in, or an
/// `error.report` — when the user started it from the Services page, or
/// (marked as such) an AI app over MCP; see [`Ctx::record_telemetry`].
/// Never for a project's dev server (its id and name are the project's),
/// nor for a name that resolves to no service.
pub fn start(ctx: &Ctx, query: &str, actor: Actor) -> Result<ServiceInfo, AppError> {
    let (id, result) = act(ctx, query, &actor, "start", |s| s.start())?;
    if reported(&id) {
        match &result {
            Ok(info) => ctx.record_telemetry(
                &actor,
                "service.start",
                Some(&info.name),
                Payload::StackOf(info.clone()),
            ),
            Err(err) => ctx.record_error(&actor, err, "service.start", &id),
        }
    }
    result
}

/// Stops the service `query` names, cleanly where it has a clean shutdown.
/// Blocks like [`start`], and is reported the same way: `service.stop` or an
/// `error.report`.
pub fn stop(ctx: &Ctx, query: &str, actor: Actor) -> Result<ServiceInfo, AppError> {
    let (id, result) = act(ctx, query, &actor, "stop", |s| s.stop())?;
    if reported(&id) {
        match &result {
            Ok(info) => {
                ctx.record_telemetry(&actor, "service.stop", Some(&info.name), Payload::None)
            }
            Err(err) => ctx.record_error(&actor, err, "service.stop", &id),
        }
    }
    result
}

/// Stops then starts the service `query` names, holding it the whole time
/// so nothing gets in between. Only a failure is reported.
pub fn restart(ctx: &Ctx, query: &str, actor: Actor) -> Result<ServiceInfo, AppError> {
    let (id, result) = act(ctx, query, &actor, "restart", |s| s.restart())?;
    if reported(&id) {
        if let Err(err) = &result {
            ctx.record_error(&actor, err, "service.restart", &id);
        }
    }
    result
}

/// Kills the service `query` names without its clean shutdown. Waits its
/// turn like the others: the UI only offers it for a running service it
/// isn't already busy with. Not reported.
pub fn force_stop(ctx: &Ctx, query: &str, actor: Actor) -> Result<ServiceInfo, AppError> {
    act(ctx, query, &actor, "force_stop", |s| s.force_stop())?.1
}

/// Starts the service `query` names as one step of another action (setting
/// up Odoo against Rezure's PostgreSQL, say): resolved, locked and recorded
/// like [`start`], but not reported to telemetry, which counts only the
/// Services page's own starts. Leaves a running service as it is.
pub fn start_unreported(ctx: &Ctx, query: &str, actor: Actor) -> Result<ServiceInfo, AppError> {
    act(ctx, query, &actor, "start", |s| s.start())?.1
}

/// [`stop`], as one step of another action — see [`start_unreported`].
pub fn stop_unreported(ctx: &Ctx, query: &str, actor: Actor) -> Result<ServiceInfo, AppError> {
    act(ctx, query, &actor, "stop", |s| s.stop())?.1
}

/// Whether a start, stop or restart of `id` goes to telemetry at all: not a
/// project's dev server. Who did it is [`Ctx::record_telemetry`]'s call.
fn reported(id: &str) -> bool {
    !dev_servers::is_dev_service(id)
}

/// Opens the web UI the service `query` names serves (Mailpit's inbox) in
/// the default browser. The address comes from the service itself, never
/// from the caller, so this can only ever open what a service reports
/// serving. Changes nothing in Rezure, so nothing is recorded.
pub fn open_web_ui(ctx: &Ctx, query: &str) -> Result<(), AppError> {
    let info = ctx.services.resolve(query)?.info();
    let url = info
        .web_url
        .ok_or_else(|| AppError::NoWebUi(info.name.clone()))?;
    if info.status != ServiceStatus::Running {
        return Err(AppError::ServiceNotRunning(info.name));
    }
    tauri_plugin_opener::open_url(&url, None::<&str>).map_err(|e| AppError::OpenFailed {
        target: url,
        reason: e.to_string(),
    })
}

/// A row of the Services page: the service, and who is busy with it right
/// now, if anyone.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ListedService {
    #[serde(flatten)]
    pub info: ServiceInfo,
    pub busy: Option<Holder>,
}

/// The Services page's rows: every service not removed with Manage
/// services, each with whoever holds it.
pub fn list_visible(ctx: &Ctx) -> Vec<ListedService> {
    let hidden = service_visibility::hidden(&ctx.settings);
    service_visibility::visible(ctx.services.list(), &hidden)
        .into_iter()
        .map(|info| ListedService {
            busy: ctx.ops.holder(&ops_lock::service_key(&info.id)),
            info,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::thread;

    use serde_json::json;

    use super::*;
    use crate::services::activity::Outcome;
    use crate::services::{Service, ServiceManager};

    /// A service with the same weak spot as a real database or dev server:
    /// a start checks it isn't running, then takes `delay` to come up and
    /// only marks itself running at the end. Without a lock around it, a
    /// second start in that window spawns a second "server", and a stop in
    /// it finds nothing to stop.
    struct Fake {
        id: &'static str,
        name: &'static str,
        fails: bool,
        delay: Duration,
        running: AtomicBool,
        /// How many times a server was brought up.
        spawned: AtomicUsize,
        /// When set, a start that brings a server up waits here until the
        /// test opens it ([`gated`]), however slow the machine is.
        gate: Option<Arc<Gate>>,
    }

    /// Holds a start inside its lock until the test says so.
    #[derive(Default)]
    struct Gate {
        open: std::sync::Mutex<bool>,
        opened: std::sync::Condvar,
    }

    impl Gate {
        fn wait(&self) {
            let mut open = self.open.lock().unwrap();
            while !*open {
                open = self.opened.wait(open).unwrap();
            }
        }

        fn open(&self) {
            *self.open.lock().unwrap() = true;
            self.opened.notify_all();
        }
    }

    impl Service for Fake {
        fn id(&self) -> &str {
            self.id
        }
        fn info(&self) -> ServiceInfo {
            ServiceInfo {
                id: self.id.to_string(),
                name: self.name.to_string(),
                category: "Test".to_string(),
                status: if self.running.load(Ordering::SeqCst) {
                    ServiceStatus::Running
                } else {
                    ServiceStatus::Stopped
                },
                version: String::new(),
                port: 80,
                cpu_percent: None,
                cpu_history: Vec::new(),
                workers: None,
                ports: vec![80],
                installed: true,
                install_id: None,
                web_url: None,
                endpoint: None,
            }
        }
        fn start(&self) -> Result<ServiceInfo, AppError> {
            if self.fails {
                return Err(AppError::PortInUse {
                    port: 80,
                    name: self.name.to_string(),
                });
            }
            if !self.running.load(Ordering::SeqCst) {
                self.spawned.fetch_add(1, Ordering::SeqCst);
                if let Some(gate) = &self.gate {
                    gate.wait();
                }
                thread::sleep(self.delay);
                self.running.store(true, Ordering::SeqCst);
            }
            Ok(self.info())
        }
        fn stop(&self) -> Result<ServiceInfo, AppError> {
            self.running.store(false, Ordering::SeqCst);
            Ok(self.info())
        }
    }

    fn fake(id: &'static str, name: &'static str) -> Arc<Fake> {
        Arc::new(Fake {
            id,
            name,
            fails: false,
            delay: Duration::ZERO,
            running: AtomicBool::new(false),
            spawned: AtomicUsize::new(0),
            gate: None,
        })
    }

    /// A service whose start stays inside its lock until `gate` opens.
    fn gated(id: &'static str, gate: &Arc<Gate>) -> Arc<Fake> {
        Arc::new(Fake {
            gate: Some(Arc::clone(gate)),
            ..Arc::try_unwrap(fake(id, "Gated")).ok().unwrap()
        })
    }

    fn slow(id: &'static str) -> Arc<Fake> {
        Arc::new(Fake {
            delay: Duration::from_millis(300),
            ..Arc::try_unwrap(fake(id, "Slow")).ok().unwrap()
        })
    }

    fn failing(id: &'static str, name: &'static str) -> Arc<Fake> {
        Arc::new(Fake {
            fails: true,
            ..Arc::try_unwrap(fake(id, name)).ok().unwrap()
        })
    }

    fn ctx_with(services: Vec<Arc<Fake>>) -> (Ctx, Arc<crate::services::ctx::RecordingSink>) {
        let handles = services.into_iter().map(|s| s as ServiceHandle).collect();
        Ctx::for_test(ServiceManager::new(handles))
    }

    /// Waits until a thread started just before holds service `id`'s key —
    /// is inside its action — however long the machine takes to get it
    /// there. (A fixed sleep was flaky on a busy machine: the second action
    /// could still get the key first.)
    fn until_held(ctx: &Ctx, id: &str) {
        let key = ops_lock::service_key(id);
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while ctx.ops.holder(&key).is_none() {
            assert!(
                std::time::Instant::now() < deadline,
                "nothing took {key} within 30s"
            );
            thread::sleep(Duration::from_millis(1));
        }
    }

    fn status(ctx: &Ctx, id: &str) -> ServiceStatus {
        ctx.services.find(id).unwrap().info().status
    }

    #[test]
    fn a_start_from_the_ui_is_reported_with_the_stack_it_came_up_in() {
        let (ctx, sink) = ctx_with(vec![fake("nginx", "Nginx")]);

        let info = start(&ctx, "nginx", Actor::Ui).unwrap();

        assert_eq!(info.status, ServiceStatus::Running);
        let recorded = sink.telemetry();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].event_type, "service.start");
        assert_eq!(recorded[0].event_name.as_deref(), Some("Nginx"));
        assert!(matches!(&recorded[0].payload, Payload::StackOf(started) if started.id == "nginx"));
    }

    #[test]
    fn a_failed_start_reports_the_error_kind() {
        let (ctx, sink) = ctx_with(vec![failing("nginx", "Nginx")]);

        let err = start(&ctx, "nginx", Actor::Ui).unwrap_err();

        assert!(matches!(err, AppError::PortInUse { port: 80, .. }));
        let recorded = sink.telemetry();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].event_type, "error.report");
        assert_eq!(recorded[0].event_name.as_deref(), Some("PortInUse"));
        assert!(matches!(
            &recorded[0].payload,
            Payload::Json(payload)
                if *payload == json!({ "action": "service.start", "service": "nginx" })
        ));
    }

    #[test]
    fn stop_and_a_failed_restart_are_reported_like_before() {
        let (ctx, sink) = ctx_with(vec![fake("nginx", "Nginx"), failing("php", "PHP")]);

        stop(&ctx, "nginx", Actor::Ui).unwrap();
        restart(&ctx, "php", Actor::Ui).unwrap_err();
        force_stop(&ctx, "nginx", Actor::Ui).unwrap();

        let recorded: Vec<(String, Option<String>)> = sink
            .telemetry()
            .into_iter()
            .map(|r| (r.event_type, r.event_name))
            .collect();
        assert_eq!(
            recorded,
            [
                ("service.stop".to_string(), Some("Nginx".to_string())),
                ("error.report".to_string(), Some("PortInUse".to_string())),
            ]
        );
    }

    #[test]
    fn a_dev_server_starts_without_being_reported() {
        let (ctx, sink) = ctx_with(vec![
            fake("dev-acme-shop", "acme-shop"),
            failing("dev-broken", "broken"),
        ]);

        assert!(start(&ctx, "dev-acme-shop", Actor::Ui).is_ok());
        assert!(start(&ctx, "dev-broken", Actor::Ui).is_err());

        assert!(sink.telemetry().is_empty());
    }

    /// Startup's own starts weren't reported before `Ctx` either, nor are the
    /// supervisor's.
    #[test]
    fn rezures_own_actions_are_not_reported() {
        let (ctx, sink) = ctx_with(vec![fake("nginx", "Nginx")]);

        start(&ctx, "nginx", Actor::Startup).unwrap();
        stop(&ctx, "nginx", Actor::Supervisor).unwrap();

        assert!(sink.telemetry().is_empty());
    }

    /// Since v3.9 an AI app's start, stop and failed restart count like the
    /// user's, each marked as coming over MCP.
    #[test]
    fn an_ai_apps_actions_are_reported_marked_as_mcp() {
        let (ctx, sink) = ctx_with(vec![fake("nginx", "Nginx"), failing("php", "PHP")]);

        start(&ctx, "nginx", claude()).unwrap();
        stop(&ctx, "nginx", claude()).unwrap();
        restart(&ctx, "php", claude()).unwrap_err();

        let recorded = sink.telemetry();
        let kinds: Vec<(&str, Option<&str>)> = recorded
            .iter()
            .map(|r| (r.event_type.as_str(), r.event_name.as_deref()))
            .collect();
        assert_eq!(
            kinds,
            [
                ("service.start", Some("Nginx")),
                ("service.stop", Some("Nginx")),
                ("error.report", Some("PortInUse")),
            ]
        );
        assert!(matches!(
            &recorded[0].payload,
            Payload::FromMcp(inner) if matches!(&**inner, Payload::StackOf(s) if s.id == "nginx")
        ));
        // A stop has no payload of its own: it gets one just for the mark.
        assert_eq!(
            recorded[1].payload.clone().build(),
            Some(json!({ "source": "mcp" }))
        );
        assert_eq!(
            recorded[2].payload.clone().build(),
            Some(json!({ "action": "service.restart", "service": "php", "source": "mcp" }))
        );
    }

    /// An AI app is turned away at once while someone else holds the
    /// service: that's it being told to wait, not an error to report.
    #[test]
    fn an_ai_app_finding_the_service_busy_is_not_reported() {
        let (ctx, sink) = ctx_with(vec![fake("php", "PHP")]);
        let _user = ctx
            .ops
            .acquire(
                &[ops_lock::service_key("php")],
                Actor::Ui,
                "stop",
                Mode::Try,
            )
            .unwrap();

        let err = start(&ctx, "php", claude()).unwrap_err();

        assert!(matches!(err, AppError::ServiceBusy { .. }), "{err:?}");
        assert!(sink.telemetry().is_empty());
    }

    #[test]
    fn an_unknown_service_is_an_error_and_not_reported() {
        let (ctx, sink) = ctx_with(vec![fake("nginx", "Nginx")]);

        let err = start(&ctx, "apache", Actor::Ui).unwrap_err();

        assert!(matches!(err, AppError::ServiceNotFound { id, .. } if id == "apache"));
        assert!(sink.telemetry().is_empty());
    }

    /// "Start all" next to a click on the same row: one server, and both
    /// calls report it running.
    #[test]
    fn two_starts_at_once_bring_up_one_server() {
        let service = slow("mariadb");
        let (ctx, _) = ctx_with(vec![Arc::clone(&service)]);

        let first = {
            let ctx = ctx.clone();
            thread::spawn(move || start(&ctx, "mariadb", Actor::Ui))
        };
        until_held(&ctx, "mariadb");
        let second = start(&ctx, "mariadb", Actor::Ui).unwrap();

        assert_eq!(
            first.join().unwrap().unwrap().status,
            ServiceStatus::Running
        );
        assert_eq!(second.status, ServiceStatus::Running);
        assert_eq!(service.spawned.load(Ordering::SeqCst), 1);
    }

    /// The race TahapFND-01 proved on a real dev server: a stop pressed
    /// while the start is still coming up has to win.
    #[test]
    fn a_stop_during_a_start_waits_for_it_then_stops() {
        let (ctx, _) = ctx_with(vec![slow("mariadb")]);

        let starter = {
            let ctx = ctx.clone();
            thread::spawn(move || start(&ctx, "mariadb", Actor::Ui))
        };
        until_held(&ctx, "mariadb");
        let stopped = stop(&ctx, "mariadb", Actor::Ui).unwrap();

        assert!(starter.join().unwrap().is_ok());
        assert_eq!(stopped.status, ServiceStatus::Stopped);
        assert_eq!(status(&ctx, "mariadb"), ServiceStatus::Stopped);
    }

    /// A stop that lands between a restart's stop and its start waits until
    /// the restart is done, rather than being undone by it.
    #[test]
    fn a_restart_holds_the_service_from_its_stop_to_its_start() {
        let service = slow("mariadb");
        service.running.store(true, Ordering::SeqCst);
        let (ctx, _) = ctx_with(vec![service]);

        let restarter = {
            let ctx = ctx.clone();
            thread::spawn(move || restart(&ctx, "mariadb", Actor::Ui))
        };
        until_held(&ctx, "mariadb");
        stop(&ctx, "mariadb", Actor::Ui).unwrap();

        assert_eq!(
            restarter.join().unwrap().unwrap().status,
            ServiceStatus::Running
        );
        assert_eq!(status(&ctx, "mariadb"), ServiceStatus::Stopped);
    }

    /// The supervisor doesn't wait on the user (it tries again next tick),
    /// and is told who has the service.
    #[test]
    fn the_supervisor_is_turned_away_while_the_user_is_busy() {
        // The user's start stays in its lock until the supervisor has
        // tried: a slow start alone could finish first on a busy machine.
        let gate = Arc::new(Gate::default());
        let (ctx, _) = ctx_with(vec![gated("php", &gate)]);

        let user = {
            let ctx = ctx.clone();
            thread::spawn(move || start(&ctx, "php", Actor::Ui))
        };
        until_held(&ctx, "php");
        let err = start(&ctx, "php", Actor::Supervisor).unwrap_err();
        gate.open();
        user.join().unwrap().unwrap();

        match err {
            AppError::ServiceBusy {
                resource,
                operation,
                by,
                ..
            } => {
                assert_eq!(resource, "Gated");
                assert_eq!(operation, "start");
                assert!(by.contains("you"), "{by}");
            }
            other => panic!("expected ServiceBusy, got {other:?}"),
        }
    }

    /// While the supervisor holds a service the page lists who, and is told
    /// when it takes the service and when it lets go.
    #[test]
    fn a_change_by_someone_else_shows_on_the_page() {
        let (ctx, sink) = ctx_with(vec![fake("php", "PHP")]);

        let mut busy_during = None;
        with_service(
            &ctx,
            &ctx.services.find("php").unwrap(),
            Actor::Supervisor,
            "restart",
            |s| {
                busy_during = list_visible(&ctx)[0].busy.clone();
                s.start()
            },
        )
        .unwrap();

        let busy = busy_during.expect("the row must say who holds it");
        assert_eq!(busy.actor, Actor::Supervisor);
        assert_eq!(busy.operation, "restart");
        assert!(list_visible(&ctx)[0].busy.is_none());

        // Taken, with the same holder the page lists, then released.
        let held = held_events(&sink);
        assert_eq!(held.len(), 2, "{held:?}");
        assert_eq!(held[0]["key"], "service:php");
        assert_eq!(held[0]["holder"]["operation"], "restart");
        assert_eq!(held[0]["holder"]["actor"]["kind"], "supervisor");
        assert_eq!(
            held[0]["holder"]["description"],
            serde_json::to_value(&busy.description).unwrap()
        );
        assert_eq!(held[1]["key"], "service:php");
        assert!(held[1]["holder"].is_null(), "{held:?}");
    }

    /// Each key an action holds is announced: LocalDB's instance key with
    /// its service's.
    #[test]
    fn every_key_held_is_announced_taken_and_released() {
        let (ctx, sink) = ctx_with(vec![fake("sqlserver", "SQL Server")]);

        with_keys(
            &ctx,
            &ctx.services.find("sqlserver").unwrap(),
            &["localdb"],
            claude(),
            "recreate",
            |s| s.start(),
        )
        .unwrap();

        let held = held_events(&sink);
        let keys: Vec<(&str, bool)> = held
            .iter()
            .map(|event| {
                (
                    event["key"].as_str().unwrap_or_default(),
                    event["holder"].is_null(),
                )
            })
            .collect();
        assert_eq!(
            keys,
            [
                ("service:sqlserver", false),
                ("localdb", false),
                ("service:sqlserver", true),
                ("localdb", true),
            ]
        );
        assert_eq!(held[0]["holder"]["actor"]["client"], "Claude Code");
    }

    #[test]
    fn the_users_own_actions_send_no_held_event() {
        let (ctx, sink) = ctx_with(vec![fake("nginx", "Nginx")]);

        start(&ctx, "nginx", Actor::Ui).unwrap();

        assert!(held_events(&sink).is_empty());
    }

    /// Turned away before taking anything: nothing to announce.
    #[test]
    fn a_caller_turned_away_announces_nothing() {
        let (ctx, sink) = ctx_with(vec![fake("php", "PHP")]);
        let _user = ctx
            .ops
            .acquire(
                &[ops_lock::service_key("php")],
                Actor::Ui,
                "stop",
                Mode::Try,
            )
            .unwrap();

        assert!(start(&ctx, "php", Actor::Supervisor).is_err());

        assert!(held_events(&sink).is_empty());
    }

    fn claude() -> Actor {
        Actor::Mcp {
            client: "Claude Code".to_string(),
        }
    }

    fn held_events(sink: &crate::services::ctx::RecordingSink) -> Vec<serde_json::Value> {
        sink.emitted()
            .into_iter()
            .filter(|(name, _)| name == HELD_EVENT)
            .map(|(_, payload)| payload)
            .collect()
    }

    #[test]
    fn a_listed_service_serializes_as_before_plus_who_is_busy() {
        let (ctx, _) = ctx_with(vec![fake("nginx", "Nginx")]);

        let row = serde_json::to_value(&list_visible(&ctx)[0]).unwrap();

        assert_eq!(row["id"], "nginx");
        assert_eq!(row["status"], "stopped");
        assert!(row["busy"].is_null());
    }

    /// What `start_service` relies on: a clone of the context moved onto a
    /// blocking thread starts the same service the caller's copy sees.
    #[test]
    fn a_start_on_another_thread_changes_the_shared_services() {
        let (ctx, sink) = ctx_with(vec![fake("nginx", "Nginx")]);

        let moved = ctx.clone();
        thread::spawn(move || start(&moved, "nginx", Actor::Ui))
            .join()
            .unwrap()
            .unwrap();

        assert_eq!(status(&ctx, "nginx"), ServiceStatus::Running);
        assert_eq!(sink.telemetry().len(), 1);
    }

    /// What TahapFND-07 asks: each verb lands in the activity stream with
    /// who asked and how it went.
    #[test]
    fn every_verb_is_recorded_with_who_asked_and_how_it_went() {
        let (ctx, _) = ctx_with(vec![fake("nginx", "Nginx"), failing("php", "PHP")]);

        start(&ctx, "nginx", Actor::Ui).unwrap();
        restart(&ctx, "Nginx", Actor::Startup).unwrap();
        start(&ctx, "php", Actor::Supervisor).unwrap_err();
        force_stop(
            &ctx,
            "nginx",
            Actor::Mcp {
                client: "Claude".to_string(),
            },
        )
        .unwrap();

        let entries: Vec<(Actor, String, String, bool)> = ctx
            .activity
            .after(0)
            .into_iter()
            .map(|e| (e.actor, e.action, e.target, e.outcome == Outcome::Done))
            .collect();
        assert_eq!(
            entries,
            [
                (Actor::Ui, "start".into(), "nginx".into(), true),
                (Actor::Startup, "restart".into(), "nginx".into(), true),
                (Actor::Supervisor, "start".into(), "php".into(), false),
                (
                    Actor::Mcp {
                        client: "Claude".into()
                    },
                    "force_stop".into(),
                    "nginx".into(),
                    true
                ),
            ]
        );
        let failed = &ctx.activity.after(0)[2];
        assert!(
            matches!(&failed.outcome, Outcome::Failed { message } if message.contains("80")),
            "{:?}",
            failed.outcome
        );
    }

    #[test]
    fn a_dev_server_is_recorded_under_its_projects_dialog() {
        let (ctx, _) = ctx_with(vec![fake("dev-shop", "shop")]);

        start(&ctx, "dev-shop", Actor::Ui).unwrap();

        assert_eq!(ctx.activity.after(0)[0].domain, Domain::DevServers);
    }

    /// Turned away while busy, nothing happened: nothing to record.
    #[test]
    fn a_busy_service_turned_away_is_not_recorded() {
        let (ctx, _) = ctx_with(vec![fake("php", "PHP")]);
        let _held = ctx
            .ops
            .acquire(
                &[ops_lock::service_key("php")],
                Actor::Ui,
                "start",
                Mode::Try,
            )
            .unwrap();

        assert!(matches!(
            start(&ctx, "php", Actor::Supervisor),
            Err(AppError::ServiceBusy { .. })
        ));
        assert!(ctx.activity.after(0).is_empty());
    }

    #[test]
    fn a_service_is_resolved_by_its_name_and_reported_under_its_id() {
        let (ctx, sink) = ctx_with(vec![fake("nginx", "Nginx")]);

        stop(&ctx, "NGINX", Actor::Ui).unwrap();

        assert_eq!(ctx.activity.after(0)[0].target, "nginx");
        assert_eq!(sink.telemetry()[0].event_name.as_deref(), Some("Nginx"));
        let err = start(&ctx, "apache", Actor::Ui).unwrap_err();
        assert_eq!(
            err.to_string(),
            "service not found: apache - choose one of: Nginx (nginx)"
        );
    }
}
