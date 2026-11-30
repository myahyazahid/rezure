//! The runtimes Rezure switches between: a fixed choice, not free text —
//! and switching their active version ([`switch_active`]), the one action
//! every runtime's Switch page row shares (TahapFND-09).

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::config::settings::Settings;
use crate::services::activity::{Actor, Change, Domain};
use crate::services::ctx::Ctx;
use crate::services::php_path::{self, Tool};
use crate::services::{composer, lifecycle, node, ops_lock, php, postgres, ServiceStatus};
use crate::utils::error::AppError;
use crate::utils::sync::lock;

/// A runtime with versions to install and switch between.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Runtime {
    Php,
    Node,
    Postgres,
    Composer,
}

impl Runtime {
    pub const ALL: [Runtime; 4] = [
        Runtime::Php,
        Runtime::Node,
        Runtime::Postgres,
        Runtime::Composer,
    ];

    /// Its id, as serialized: `php`, `node`, `postgres`, `composer`.
    pub fn id(self) -> &'static str {
        match self {
            Self::Php => "php",
            Self::Node => "node",
            Self::Postgres => "postgres",
            Self::Composer => "composer",
        }
    }

    /// The key that guards switching its active version — see
    /// `services::ops_lock`.
    pub fn ops_key(self) -> String {
        format!("runtime:{}", self.id())
    }

    /// The installed version `version` names, exactly or as the one
    /// installed version it's the start of — see `services::resolve`.
    pub fn resolve_installed(self, version: &str) -> Result<String, AppError> {
        Ok(match self {
            Self::Php => php::resolve_installed(version)?.version,
            Self::Node => node::resolve_installed(version)?.version,
            Self::Postgres => postgres::resolve_installed(version)?.version,
            Self::Composer => composer::resolve_installed(version)?.version,
        })
    }
}

impl fmt::Display for Runtime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Php => "PHP",
            Self::Node => "Node.js",
            Self::Postgres => "PostgreSQL",
            Self::Composer => "Composer",
        })
    }
}

/// Parses an id or a common name for it, ignoring case: `PHP`, `nodejs`,
/// `Node.js`, `postgresql`, `pg`.
impl FromStr for Runtime {
    type Err = AppError;

    fn from_str(value: &str) -> Result<Self, AppError> {
        match value.trim().to_lowercase().as_str() {
            "php" => Ok(Self::Php),
            "node" | "nodejs" | "node.js" => Ok(Self::Node),
            "postgres" | "postgresql" | "pg" => Ok(Self::Postgres),
            "composer" => Ok(Self::Composer),
            _ => Err(AppError::InvalidChoice {
                what: "runtime".to_string(),
                value: value.to_string(),
                available: Self::ALL.iter().map(|r| r.id().to_string()).collect(),
            }),
        }
    }
}

// ------------------------------------------------------------------ switching

/// The key for the PATH junctions (`current\php`, `current\node`,
/// `current\composer`) and the user's PATH entries.
pub const PATH_KEY: &str = "php_path";

impl Runtime {
    /// The service that runs on the active version and has to move with
    /// it, if there is one: the default PHP service, and PostgreSQL.
    pub fn service_id(self) -> Option<&'static str> {
        match self {
            Self::Php => Some("php"),
            Self::Postgres => Some(postgres::SERVICE_ID),
            Self::Node | Self::Composer => None,
        }
    }

    /// Whether "Use Rezure's PHP everywhere" puts this runtime on the
    /// user's PATH through a junction that follows the active version.
    pub fn has_path_link(self) -> bool {
        !matches!(self, Self::Postgres)
    }

    /// Where a change to it shows up.
    pub fn domain(self) -> Domain {
        match self {
            Self::Php => Domain::Php,
            Self::Node => Domain::Node,
            Self::Postgres => Domain::Postgres,
            Self::Composer => Domain::Composer,
        }
    }

    /// The setting that remembers the active version across launches. None
    /// for Composer, which never had one: its newest installed version is
    /// picked again on each launch.
    fn setting(self, settings: &mut Settings) -> Option<&mut Option<String>> {
        match self {
            Self::Php => Some(&mut settings.active_php_version),
            Self::Node => Some(&mut settings.active_node_version),
            Self::Postgres => Some(&mut settings.active_postgres_version),
            Self::Composer => None,
        }
    }
}

/// What a switch did beyond changing the active version.
#[derive(Debug)]
pub struct SwitchOutcome {
    /// The full version now active (`8.3` names 8.3.20).
    pub version: String,
    /// Whether a running service was moved onto it.
    pub restarted: bool,
    /// Why moving it failed, if it did. Reported beside the switch, not as
    /// its error: the version did change, and the UI has to show both.
    pub restart_error: Option<AppError>,
}

/// The parts of a switch that touch this machine: the installed versions,
/// the process-wide active version, and the PATH junctions. Behind a trait
/// so a test can switch without changing the real PHP for the whole test
/// run, or the user's PATH.
pub trait RuntimeSystem {
    /// The installed version `version` names — see `resolve_installed`.
    fn resolve(&self, runtime: Runtime, version: &str) -> Result<String, AppError>;
    /// The active version right now.
    fn active(&self, runtime: Runtime) -> String;
    /// Makes `version` the active one, in memory.
    fn activate(&self, runtime: Runtime, version: &str) -> Result<(), AppError>;
    /// Whether "Use Rezure's PHP everywhere" is on.
    fn path_link_on(&self) -> bool;
    /// Re-points the runtime's PATH junction at its active version.
    fn relink(&self, runtime: Runtime) -> Result<(), AppError>;
}

/// The real [`RuntimeSystem`].
pub struct ThisMachine;

impl RuntimeSystem for ThisMachine {
    fn resolve(&self, runtime: Runtime, version: &str) -> Result<String, AppError> {
        runtime.resolve_installed(version)
    }

    fn active(&self, runtime: Runtime) -> String {
        match runtime {
            Runtime::Php => php::active_id(),
            Runtime::Node => node::active_id(),
            Runtime::Postgres => postgres::active_id(),
            Runtime::Composer => composer::active_id(),
        }
    }

    fn activate(&self, runtime: Runtime, version: &str) -> Result<(), AppError> {
        match runtime {
            Runtime::Php => php::set_active(version).map(|_| ()),
            Runtime::Node => node::set_active(version).map(|_| ()),
            Runtime::Postgres => postgres::set_active(version).map(|_| ()),
            Runtime::Composer => composer::set_active(version).map(|_| ()),
        }
    }

    fn path_link_on(&self) -> bool {
        php_path::enabled().unwrap_or_else(|err| {
            log::warn!("could not read whether the PHP link is on: {err}");
            false
        })
    }

    fn relink(&self, runtime: Runtime) -> Result<(), AppError> {
        match runtime {
            Runtime::Php => php_path::sync(),
            Runtime::Node => php_path::sync_tool(Tool::Node),
            Runtime::Composer => php_path::sync_tool(Tool::Composer),
            Runtime::Postgres => Ok(()),
        }
    }
}

/// Switches `runtime`'s active version to the installed one `version`
/// names, and carries everything that depends on it along:
///
/// - the choice is saved, so it survives a restart (best-effort: the switch
///   itself already happened, so a write failure is logged, not returned);
/// - the PATH junction is re-pointed when "Use Rezure's PHP everywhere" is
///   on, so `php -v` in a new terminal agrees (best-effort, likewise);
/// - a running service is moved onto the new version, only if it was
///   running. PHP is restarted after the switch (it resolves its binary at
///   spawn), and a failed restart is reported beside the outcome.
///   PostgreSQL is stopped *before* — its data directory is per major
///   version, and only the old one can be shut down cleanly in — and
///   started after; a stop that fails cancels the switch.
///
/// Holds `runtime:<id>`, `php_path` (where there's a link) and the
/// service's key for the whole of it, waiting or not as
/// `lifecycle::mode_for` says for `actor`. Recorded with who asked; the
/// service's restart is recorded too. Blocks for as long as the restart
/// takes.
pub fn switch_active(
    ctx: &Ctx,
    runtime: Runtime,
    version: &str,
    actor: Actor,
) -> Result<SwitchOutcome, AppError> {
    switch_on(ctx, &ThisMachine, runtime, version, actor)
}

fn switch_on(
    ctx: &Ctx,
    system: &dyn RuntimeSystem,
    runtime: Runtime,
    version: &str,
    actor: Actor,
) -> Result<SwitchOutcome, AppError> {
    let version = system.resolve(runtime, version)?;
    let stops_first = runtime == Runtime::Postgres;
    let mut outcome = SwitchOutcome {
        version: version.clone(),
        restarted: false,
        restart_error: None,
    };
    // Moving PostgreSQL to the version it's on would stop and start it for
    // nothing.
    if stops_first && system.active(runtime) == version {
        return Ok(outcome);
    }

    let service = runtime
        .service_id()
        .map(|id| ctx.services.find(id))
        .transpose()?;
    let mut keys = vec![runtime.ops_key()];
    if runtime.has_path_link() {
        keys.push(PATH_KEY.to_string());
    }
    if let Some(service) = &service {
        keys.push(ops_lock::service_key(service.id()));
    }
    let _held = ctx
        .ops
        .acquire(&keys, actor.clone(), "switch", lifecycle::mode_for(&actor))?;

    let running = service
        .as_ref()
        .filter(|service| service.info().status != ServiceStatus::Stopped);
    if let (true, Some(service)) = (stops_first, running) {
        let stopped = service.stop();
        lifecycle::record(
            ctx,
            actor.clone(),
            Domain::Services,
            "stop",
            service.id(),
            &stopped,
        );
        stopped?;
    }

    if let Err(err) = system.activate(runtime, &version) {
        let change = Change::new(actor, runtime.domain(), "switch", &version);
        ctx.record_activity(change.failed(err.to_string()));
        return Err(err);
    }
    remember(ctx, runtime, &version);
    if runtime.has_path_link() && system.path_link_on() {
        if let Err(err) = system.relink(runtime) {
            log::warn!("could not re-point the {runtime} PATH link: {err}");
        }
    }

    if let Some(service) = running {
        let (operation, moved) = if stops_first {
            ("start", service.start())
        } else {
            ("restart", service.restart())
        };
        lifecycle::record(
            ctx,
            actor.clone(),
            Domain::Services,
            operation,
            service.id(),
            &moved,
        );
        match moved {
            Ok(_) => outcome.restarted = true,
            Err(err) => outcome.restart_error = Some(err),
        }
    }

    ctx.record_activity(Change::new(actor, runtime.domain(), "switch", &version));
    Ok(outcome)
}

/// Saves `version` as `runtime`'s active one. Best-effort: the in-memory
/// settings change either way, as they always did.
fn remember(ctx: &Ctx, runtime: Runtime, version: &str) {
    let mut current = lock(&ctx.settings.0);
    let mut next = current.clone();
    let Some(setting) = runtime.setting(&mut next) else {
        return;
    };
    *setting = Some(version.to_string());
    if let Err(err) = ctx.settings.persist(&next) {
        log::warn!("failed to persist the active {runtime} version: {err}");
    }
    *current = next;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_runtime_parses_from_its_id_or_common_names() {
        assert_eq!("php".parse::<Runtime>().unwrap(), Runtime::Php);
        assert_eq!(" Node.js ".parse::<Runtime>().unwrap(), Runtime::Node);
        assert_eq!("PostgreSQL".parse::<Runtime>().unwrap(), Runtime::Postgres);
        assert_eq!("composer".parse::<Runtime>().unwrap(), Runtime::Composer);
    }

    #[test]
    fn anything_else_lists_the_runtimes() {
        let err = "ruby".parse::<Runtime>().unwrap_err();
        assert_eq!(
            err.to_string(),
            "ruby isn't a runtime - choose one of: php, node, postgres, composer"
        );
    }

    #[test]
    fn it_serializes_as_its_id_and_keys_its_lock() {
        assert_eq!(serde_json::to_value(Runtime::Node).unwrap(), "node");
        assert_eq!(
            serde_json::from_value::<Runtime>(serde_json::json!("postgres")).unwrap(),
            Runtime::Postgres
        );
        assert_eq!(Runtime::Php.ops_key(), "runtime:php");
    }

    // -------------------------------------------------------------- switching

    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    use crate::services::activity::Outcome;
    use crate::services::{resolve, Service, ServiceHandle, ServiceInfo, ServiceManager};

    /// A machine with a fixed set of installed versions, an active version
    /// per runtime in memory, and a PATH link that's on or off. Everything
    /// it's asked to do goes into `log`, shared with the fake services.
    struct FakeSystem {
        installed: Vec<String>,
        active: Mutex<HashMap<Runtime, String>>,
        link_on: bool,
        fail_activate: bool,
        log: Arc<Mutex<Vec<String>>>,
    }

    impl RuntimeSystem for FakeSystem {
        fn resolve(&self, _runtime: Runtime, version: &str) -> Result<String, AppError> {
            resolve::version(
                "version",
                version,
                self.installed
                    .iter()
                    .map(|v| (v.clone(), v.clone()))
                    .collect(),
                |version, available| AppError::PhpVersionNotFound { version, available },
            )
        }
        fn active(&self, runtime: Runtime) -> String {
            lock(&self.active)
                .get(&runtime)
                .cloned()
                .unwrap_or_default()
        }
        fn activate(&self, runtime: Runtime, version: &str) -> Result<(), AppError> {
            if self.fail_activate {
                return Err(AppError::Io("activation failed".to_string()));
            }
            lock(&self.log).push(format!("activate:{version}"));
            lock(&self.active).insert(runtime, version.to_string());
            Ok(())
        }
        fn path_link_on(&self) -> bool {
            self.link_on
        }
        fn relink(&self, runtime: Runtime) -> Result<(), AppError> {
            lock(&self.log).push(format!("relink:{}", runtime.id()));
            Ok(())
        }
    }

    struct FakeService {
        id: &'static str,
        running: AtomicBool,
        fail_start: bool,
        log: Arc<Mutex<Vec<String>>>,
    }

    impl Service for FakeService {
        fn id(&self) -> &str {
            self.id
        }
        fn info(&self) -> ServiceInfo {
            ServiceInfo {
                id: self.id.to_string(),
                name: self.id.to_string(),
                category: "Test".to_string(),
                status: if self.running.load(Ordering::SeqCst) {
                    ServiceStatus::Running
                } else {
                    ServiceStatus::Stopped
                },
                version: String::new(),
                port: 0,
                cpu_percent: None,
                cpu_history: Vec::new(),
                workers: None,
                ports: Vec::new(),
                installed: true,
                install_id: None,
                web_url: None,
                endpoint: None,
            }
        }
        fn start(&self) -> Result<ServiceInfo, AppError> {
            lock(&self.log).push(format!("start:{}", self.id));
            if self.fail_start {
                return Err(AppError::PortInUse {
                    port: 9100,
                    name: self.id.to_string(),
                });
            }
            self.running.store(true, Ordering::SeqCst);
            Ok(self.info())
        }
        fn stop(&self) -> Result<ServiceInfo, AppError> {
            lock(&self.log).push(format!("stop:{}", self.id));
            self.running.store(false, Ordering::SeqCst);
            Ok(self.info())
        }
    }

    struct Rig {
        ctx: Ctx,
        system: FakeSystem,
        log: Arc<Mutex<Vec<String>>>,
    }

    impl Rig {
        fn calls(&self) -> Vec<String> {
            lock(&self.log).clone()
        }
    }

    /// PHP 8.4.1 and 8.3.20 installed, 8.3.20 active; the `php` and
    /// `postgres` services running or not as asked.
    fn rig(running: bool, link_on: bool, fail_start: bool) -> Rig {
        let log = Arc::new(Mutex::new(Vec::new()));
        let service = |id: &'static str| -> ServiceHandle {
            Arc::new(FakeService {
                id,
                running: AtomicBool::new(running),
                fail_start,
                log: Arc::clone(&log),
            })
        };
        let (ctx, _) = Ctx::for_test(ServiceManager::new(vec![
            service("php"),
            service("postgres"),
        ]));
        let system = FakeSystem {
            installed: vec!["8.4.1".to_string(), "8.3.20".to_string()],
            active: Mutex::new(HashMap::from([
                (Runtime::Php, "8.3.20".to_string()),
                (Runtime::Postgres, "8.3.20".to_string()),
            ])),
            link_on,
            fail_activate: false,
            log: Arc::clone(&log),
        };
        Rig { ctx, system, log }
    }

    #[test]
    fn a_switch_saves_the_choice_relinks_and_restarts_a_running_php() {
        let r = rig(true, true, false);

        let outcome = switch_on(&r.ctx, &r.system, Runtime::Php, "8.4", Actor::Ui).unwrap();

        assert_eq!(outcome.version, "8.4.1");
        assert!(outcome.restarted && outcome.restart_error.is_none());
        assert_eq!(
            r.calls(),
            ["activate:8.4.1", "relink:php", "stop:php", "start:php"]
        );
        assert_eq!(
            lock(&r.ctx.settings.0).active_php_version.as_deref(),
            Some("8.4.1")
        );
        let last = r.ctx.activity.after(0).pop().unwrap();
        assert_eq!(
            (last.domain, last.action.as_str(), last.target.as_str()),
            (Domain::Php, "switch", "8.4.1")
        );
        assert!(r.ctx.ops.holder("runtime:php").is_none());
    }

    #[test]
    fn a_stopped_service_stays_stopped_and_an_off_link_stays_put() {
        let r = rig(false, false, false);

        let outcome = switch_on(&r.ctx, &r.system, Runtime::Php, "8.4.1", Actor::Ui).unwrap();

        assert!(!outcome.restarted);
        assert_eq!(r.calls(), ["activate:8.4.1"]);
    }

    #[test]
    fn a_version_not_installed_is_refused_before_anything_changes() {
        let r = rig(true, true, false);

        let err = switch_on(&r.ctx, &r.system, Runtime::Php, "9.9", Actor::Ui).unwrap_err();

        assert!(
            matches!(err, AppError::PhpVersionNotFound { .. }),
            "{err:?}"
        );
        assert!(r.calls().is_empty());
        assert_eq!(lock(&r.ctx.settings.0).active_php_version, None);
        assert!(r.ctx.activity.after(0).is_empty());
    }

    /// The switch happened even though PHP didn't come back: both are
    /// reported, and the choice is kept.
    #[test]
    fn a_failed_restart_is_reported_beside_a_switch_that_happened() {
        let r = rig(true, false, true);

        let outcome = switch_on(&r.ctx, &r.system, Runtime::Php, "8.4.1", Actor::Ui).unwrap();

        assert!(!outcome.restarted);
        assert!(matches!(
            outcome.restart_error,
            Some(AppError::PortInUse { .. })
        ));
        assert_eq!(
            lock(&r.ctx.settings.0).active_php_version.as_deref(),
            Some("8.4.1")
        );
        let restart = r
            .ctx
            .activity
            .after(0)
            .into_iter()
            .find(|e| e.action == "restart")
            .unwrap();
        assert!(matches!(restart.outcome, Outcome::Failed { .. }));
    }

    /// PostgreSQL stops on its old version's data before the switch, starts
    /// after, and has no PATH link to move.
    #[test]
    fn postgres_is_stopped_before_the_switch_and_started_after() {
        let r = rig(true, true, false);

        switch_on(&r.ctx, &r.system, Runtime::Postgres, "8.4.1", Actor::Ui).unwrap();

        assert_eq!(
            r.calls(),
            ["stop:postgres", "activate:8.4.1", "start:postgres"]
        );
        assert_eq!(
            lock(&r.ctx.settings.0).active_postgres_version.as_deref(),
            Some("8.4.1")
        );
    }

    #[test]
    fn postgres_to_the_version_it_is_on_does_nothing() {
        let r = rig(true, true, false);

        switch_on(&r.ctx, &r.system, Runtime::Postgres, "8.3.20", Actor::Ui).unwrap();

        assert!(r.calls().is_empty());
        assert!(r.ctx.activity.after(0).is_empty());
    }

    /// Node.js and Composer have no service; Composer has no setting.
    #[test]
    fn node_and_composer_only_switch_and_relink() {
        let r = rig(true, true, false);

        switch_on(&r.ctx, &r.system, Runtime::Node, "8.4.1", Actor::Ui).unwrap();
        switch_on(&r.ctx, &r.system, Runtime::Composer, "8.3.20", Actor::Ui).unwrap();

        assert_eq!(
            r.calls(),
            [
                "activate:8.4.1",
                "relink:node",
                "activate:8.3.20",
                "relink:composer"
            ]
        );
        let settings = lock(&r.ctx.settings.0);
        assert_eq!(settings.active_node_version.as_deref(), Some("8.4.1"));
        assert_eq!(settings.active_php_version, None);
    }

    #[test]
    fn a_failed_activation_is_recorded_and_changes_nothing_else() {
        let mut r = rig(true, true, false);
        r.system.fail_activate = true;

        let err = switch_on(&r.ctx, &r.system, Runtime::Php, "8.4.1", Actor::Ui).unwrap_err();

        assert!(matches!(err, AppError::Io(_)));
        assert!(r.calls().is_empty());
        let entry = &r.ctx.activity.after(0)[0];
        assert!(matches!(entry.outcome, Outcome::Failed { .. }));
    }
}
