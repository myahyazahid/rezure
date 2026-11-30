//! Services the user wants running as soon as Rezure opens.
//!
//! Rezure starts nothing by itself, on purpose: a database holds hundreds of
//! MB, and most sessions need only some of what's installed. But some things
//! outside Rezure expect a service to be there from the start — an app
//! installed as a Windows service (Odoo) connects to PostgreSQL the moment
//! Windows boots, a queue worker in a terminal expects Redis. Ticking a
//! service here, with Start with Windows on, covers that. Per service rather
//! than one switch for all, since it's usually one database that's needed.

use crate::config::settings;
use crate::services::activity::{Actor, Change, Domain};
use crate::services::ctx::Ctx;
use crate::services::lifecycle;
use crate::services::{service_visibility, ServiceStatus};
use crate::utils::error::AppError;
use crate::utils::sync::lock;

/// Marks the service `query` names to start, or not, when Rezure opens,
/// and returns the settings as they then stand. Only the ids the Services
/// page lists by themselves: a pooled PHP version starts with PHP, and a
/// dev server only ever for its project — see
/// `service_visibility::resolve_listable`.
pub fn set(ctx: &Ctx, query: &str, on: bool, actor: Actor) -> Result<settings::Settings, AppError> {
    let id = service_visibility::resolve_listable(ctx, query)?;

    let next = {
        let mut current = lock(&ctx.settings.0);
        let mut next = current.clone();
        next.start_on_launch.retain(|s| *s != id);
        if on {
            next.start_on_launch.push(id.clone());
        }
        ctx.settings.persist(&next)?;
        *current = next.clone();
        next
    };
    ctx.record_activity(
        Change::new(actor, Domain::Settings, "start_on_launch", &id).detail(if on {
            "on"
        } else {
            "off"
        }),
    );
    Ok(next)
}

/// Starts every service marked to, skipping any taken off the Services page,
/// not installed, or already running (a previous session's orphan is
/// `start`'s to deal with). A failure is logged and doesn't stop the rest —
/// the Services page shows each one's state either way.
///
/// Each start goes through [`lifecycle::start`] as [`Actor::Startup`], so a
/// click on the same row while Rezure is still opening waits for it rather
/// than starting a second server.
pub fn start_marked(ctx: &Ctx, marked: &[String], hidden: &[String]) {
    for id in marked {
        if hidden.contains(id) {
            continue;
        }
        let Ok(service) = ctx.services.find(id) else {
            log::warn!("{id} is set to start with Rezure but no longer exists");
            continue;
        };
        let info = service.info();
        if !info.installed || info.status != ServiceStatus::Stopped {
            continue;
        }
        match lifecycle::start(ctx, id, Actor::Startup) {
            Ok(_) => log::info!("started {id} on launch"),
            Err(err) => log::warn!("could not start {id} on launch: {err}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::ServiceManager;
    use crate::services::{Service, ServiceHandle, ServiceInfo};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;

    struct Fake {
        id: &'static str,
        installed: bool,
        running: AtomicBool,
        starts: Arc<AtomicUsize>,
    }

    impl Service for Fake {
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
                installed: self.installed,
                install_id: None,
                web_url: None,
                endpoint: None,
            }
        }
        fn start(&self) -> Result<ServiceInfo, AppError> {
            self.running.store(true, Ordering::SeqCst);
            self.starts.fetch_add(1, Ordering::SeqCst);
            Ok(self.info())
        }
        fn stop(&self) -> Result<ServiceInfo, AppError> {
            self.running.store(false, Ordering::SeqCst);
            Ok(self.info())
        }
    }

    fn fake(
        id: &'static str,
        installed: bool,
        running: bool,
        starts: &Arc<AtomicUsize>,
    ) -> ServiceHandle {
        Arc::new(Fake {
            id,
            installed,
            running: AtomicBool::new(running),
            starts: Arc::clone(starts),
        })
    }

    #[test]
    fn only_marked_installed_shown_and_stopped_services_are_started() {
        let starts = Arc::new(AtomicUsize::new(0));
        let manager = ServiceManager::new(vec![
            fake("postgres", true, false, &starts),
            fake("mariadb", true, false, &starts),
            fake("mailpit", false, false, &starts),
            fake("nginx", true, true, &starts),
            fake("sqlserver", true, false, &starts),
        ]);
        let marked: Vec<String> = ["postgres", "mailpit", "nginx", "sqlserver", "gone"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let (ctx, _) = Ctx::for_test(manager.clone());
        start_marked(&ctx, &marked, &["sqlserver".to_string()]);

        // postgres only: mariadb isn't marked, mailpit isn't installed, nginx
        // already runs, sqlserver is hidden, and "gone" doesn't exist.
        assert_eq!(starts.load(Ordering::SeqCst), 1);
        assert_eq!(
            manager.find("postgres").unwrap().info().status,
            ServiceStatus::Running
        );
        assert_eq!(
            manager.find("mariadb").unwrap().info().status,
            ServiceStatus::Stopped
        );
    }

    /// Marked or unmarked by name, saved, and recorded; a pooled PHP
    /// version is refused like an unknown id.
    #[test]
    fn marking_a_service_saves_it_and_records_who() {
        let starts = Arc::new(AtomicUsize::new(0));
        let (ctx, _) = Ctx::for_test(ServiceManager::new(vec![
            fake("postgres", true, false, &starts),
            fake("php-8.2.0", true, false, &starts),
        ]));

        let settings = set(&ctx, "postgres", true, Actor::Ui).unwrap();
        assert_eq!(settings.start_on_launch, ["postgres"]);
        assert_eq!(lock(&ctx.settings.0).start_on_launch, ["postgres"]);
        let entry = &ctx.activity.after(0)[0];
        assert_eq!(
            (entry.domain, entry.action.as_str(), entry.detail.as_deref()),
            (Domain::Settings, "start_on_launch", Some("on"))
        );

        assert!(set(&ctx, "postgres", false, Actor::Ui)
            .unwrap()
            .start_on_launch
            .is_empty());
        assert!(matches!(
            set(&ctx, "php-8.2.0", true, Actor::Ui),
            Err(AppError::ServiceNotFound { .. })
        ));
    }
}
