//! Which services the Services page shows — the Manage services choice.
//!
//! Rezure registers every service it knows (`process::real_services`), but
//! not every user needs every one: someone on MySQL has no use for a SQL
//! Server card, and someone on SQL Server has none for MariaDB's. Removing a
//! service here takes it off the Services page, and with it out of Start
//! all, Restart all and Stop all, which act on what the page lists. Nothing
//! is uninstalled and no data is touched; adding it back restores the card
//! as it was.
//!
//! The choice is stored as the ids the user removed
//! ([`Settings::hidden_services`](crate::config::settings::Settings::hidden_services)),
//! not the ones they kept, so a service a later Rezure adds shows up instead
//! of staying invisible until someone thinks to look for it here.

use serde::Serialize;

use super::activity::{Actor, Change, Domain};
use super::ctx::Ctx;
use super::{dev_servers, lifecycle, resolve};
use super::{ServiceHandle, ServiceInfo, ServiceStatus};
use crate::config::settings::SettingsState;
use crate::utils::error::AppError;
use crate::utils::sync::lock;

/// The services project sites are served through. Removing one is allowed —
/// someone may only want Rezure for its databases — but the Manage services
/// list says what it costs.
const SERVES_SITES: &[&str] = &["nginx", "php"];

/// One row of the Manage services list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedService {
    pub id: String,
    pub name: String,
    pub category: String,
    /// On the Services page.
    pub shown: bool,
    pub installed: bool,
    /// Running, or for PHP any of its pooled versions is. Removing the
    /// service stops it first.
    pub running: bool,
    /// Project sites stop loading without it.
    pub serves_sites: bool,
}

/// The id a service is shown or hidden under. Pooled PHP instances
/// (`php-8.3.0`, see `php_pool`) come and go as projects pin versions, so
/// they aren't listed on their own: they follow PHP.
pub fn group_of(id: &str) -> &str {
    if id.starts_with("php-") {
        "php"
    } else {
        id
    }
}

fn is_hidden(hidden: &[String], id: &str) -> bool {
    let group = group_of(id);
    hidden.iter().any(|h| h == group)
}

/// The ids the user has removed, as currently in memory.
pub fn hidden(state: &SettingsState) -> Vec<String> {
    lock(&state.0).hidden_services.clone()
}

/// Whether the Services page and Manage services list `id` by itself.
fn is_listable(id: &str) -> bool {
    group_of(id) == id && !dev_servers::is_dev_service(id)
}

/// The listable service `query` names — its id, or its display name
/// ignoring case — for an action that only applies to those (removing a
/// service, marking it to start on launch). A pooled PHP version or a dev
/// server is refused like an unknown id, with the listable ones offered.
pub fn resolve_listable(ctx: &Ctx, query: &str) -> Result<String, AppError> {
    let choices = ctx
        .services
        .handles()
        .into_iter()
        .filter(|service| is_listable(service.id()))
        .map(|service| {
            let id = service.id().to_string();
            resolve::Choice::new(id.clone(), service.info().name, id)
        })
        .collect();
    resolve::by_name("service", query, choices, |id, available| {
        AppError::ServiceNotFound { id, available }
    })
}

/// The ids the Services page and Manage services list by themselves: no
/// pooled PHP version (it goes with PHP) and no dev server (its project's).
pub fn listable_ids(handles: &[ServiceHandle]) -> Vec<String> {
    handles
        .iter()
        .map(|s| s.id())
        .filter(|id| is_listable(id))
        .map(str::to_string)
        .collect()
}

/// The Manage services list as it stands.
pub fn managed(ctx: &Ctx) -> Vec<ManagedService> {
    catalog(&ctx.services.list(), &hidden(&ctx.settings))
}

/// What the Services page lists: every service that hasn't been removed.
///
/// A removed service that is running anyway stays listed until it stops.
/// Removing one stops it, but something else can start it again — the
/// project requirements check starts Mailpit — and a running service with no
/// row would hold its port with no way to stop it from the page.
///
/// Projects' dev servers are never listed: they belong to the Projects page
/// (its Dev servers dialog), and being on this page would put them in Start
/// all, which they must never be part of — see `services::dev_servers`.
pub fn visible(services: Vec<ServiceInfo>, hidden: &[String]) -> Vec<ServiceInfo> {
    services
        .into_iter()
        .filter(|s| !dev_servers::is_dev_service(&s.id))
        .filter(|s| !is_hidden(hidden, &s.id) || s.status != ServiceStatus::Stopped)
        .collect()
}

/// The Manage services list: one row per registered service, in the
/// Services page's order, with pooled PHP versions folded into PHP.
pub fn catalog(services: &[ServiceInfo], hidden: &[String]) -> Vec<ManagedService> {
    services
        .iter()
        .filter(|s| group_of(&s.id) == s.id && !dev_servers::is_dev_service(&s.id))
        .map(|s| ManagedService {
            id: s.id.clone(),
            name: s.name.clone(),
            category: s.category.clone(),
            shown: !is_hidden(hidden, &s.id),
            installed: s.installed,
            running: services
                .iter()
                .any(|other| group_of(&other.id) == s.id && other.status != ServiceStatus::Stopped),
            serves_sites: SERVES_SITES.contains(&s.id.as_str()),
        })
        .collect()
}

/// Puts the service `query` names back on the Services page, or takes it
/// off, and returns the Manage services list as it then stands.
///
/// Taking it off stops it first — PHP's pooled versions included — so a
/// removed service never keeps running out of sight. Each stop holds its
/// service's key and is recorded like any other stop, but isn't reported to
/// telemetry (it never was: only the Services page's own Stop is). A failed
/// stop leaves it listed and is returned as the error.
///
/// Only the ids the Manage services list offers: a pooled PHP version is
/// shown or hidden with PHP, never by itself — see [`resolve_listable`].
pub fn set_shown(
    ctx: &Ctx,
    query: &str,
    shown: bool,
    actor: Actor,
) -> Result<Vec<ManagedService>, AppError> {
    let id = resolve_listable(ctx, query)?;

    if !shown {
        for service in ctx
            .services
            .handles()
            .iter()
            .filter(|s| group_of(s.id()) == id)
        {
            if service.info().status != ServiceStatus::Stopped {
                let result =
                    lifecycle::with_service(ctx, service, actor.clone(), "stop", |s| s.stop());
                lifecycle::record(
                    ctx,
                    actor.clone(),
                    lifecycle::domain_of(service.id()),
                    "stop",
                    service.id(),
                    &result,
                );
                result?;
            }
        }
    }

    {
        let mut current = lock(&ctx.settings.0);
        let mut next = current.clone();
        next.hidden_services.retain(|h| *h != id);
        if !shown {
            next.hidden_services.push(id.clone());
        }
        ctx.settings.persist(&next)?;
        *current = next;
    }
    let action = if shown { "show" } else { "hide" };
    ctx.record_activity(Change::new(actor, Domain::Services, action, &id));
    Ok(managed(ctx))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    use super::*;
    use crate::services::{Service, ServiceManager};

    /// A service that's running or not, named after its id in capitals.
    struct Fake {
        id: &'static str,
        running: AtomicBool,
    }

    impl Fake {
        fn is_running(&self) -> bool {
            self.running.load(Ordering::SeqCst)
        }
    }

    impl Service for Fake {
        fn id(&self) -> &str {
            self.id
        }
        fn info(&self) -> ServiceInfo {
            info(
                self.id,
                if self.is_running() {
                    ServiceStatus::Running
                } else {
                    ServiceStatus::Stopped
                },
            )
        }
        fn start(&self) -> Result<ServiceInfo, AppError> {
            self.running.store(true, Ordering::SeqCst);
            Ok(self.info())
        }
        fn stop(&self) -> Result<ServiceInfo, AppError> {
            self.running.store(false, Ordering::SeqCst);
            Ok(self.info())
        }
    }

    fn fake(id: &'static str, running: bool) -> Arc<Fake> {
        Arc::new(Fake {
            id,
            running: AtomicBool::new(running),
        })
    }

    fn info(id: &str, status: ServiceStatus) -> ServiceInfo {
        ServiceInfo {
            id: id.to_string(),
            name: id.to_uppercase(),
            category: "Test".to_string(),
            status,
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

    fn removed(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| id.to_string()).collect()
    }

    fn ids(services: &[ServiceInfo]) -> Vec<&str> {
        services.iter().map(|s| s.id.as_str()).collect()
    }

    /// A dev server is the Projects page's, never a Services page row — and
    /// so never part of Start all.
    #[test]
    fn dev_servers_are_never_on_the_services_page() {
        let services = vec![
            info("nginx", ServiceStatus::Running),
            info("dev-astro-web", ServiceStatus::Running),
            info("dev-blog", ServiceStatus::Stopped),
        ];
        assert_eq!(ids(&visible(services.clone(), &[])), ["nginx"]);
        let catalog = catalog(&services, &[]);
        assert_eq!(catalog.len(), 1);
        assert_eq!(catalog[0].id, "nginx");
    }

    #[test]
    fn removed_services_leave_the_page() {
        let services = vec![
            info("nginx", ServiceStatus::Stopped),
            info("mariadb", ServiceStatus::Stopped),
            info("sqlserver", ServiceStatus::Stopped),
        ];
        let shown = visible(services, &removed(&["sqlserver"]));
        assert_eq!(ids(&shown), ["nginx", "mariadb"]);
    }

    #[test]
    fn pooled_php_versions_follow_php() {
        let services = vec![
            info("php", ServiceStatus::Stopped),
            info("php-8.2.0", ServiceStatus::Stopped),
            info("mariadb", ServiceStatus::Stopped),
        ];
        let shown = visible(services.clone(), &removed(&["php"]));
        assert_eq!(ids(&shown), ["mariadb"]);

        // The list offers PHP once, not once per pinned version.
        let rows = catalog(&services, &[]);
        assert_eq!(
            rows.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            ["php", "mariadb"]
        );
    }

    /// Something other than the Services page can start a removed service;
    /// it must stay reachable until it stops again.
    #[test]
    fn a_removed_service_that_is_running_stays_listed() {
        let services = vec![
            info("mailpit", ServiceStatus::Running),
            info("sqlserver", ServiceStatus::Stopped),
        ];
        let shown = visible(services, &removed(&["mailpit", "sqlserver"]));
        assert_eq!(ids(&shown), ["mailpit"]);
    }

    #[test]
    fn php_reads_as_running_while_a_pooled_version_is() {
        let services = vec![
            info("php", ServiceStatus::Stopped),
            info("php-8.2.0", ServiceStatus::Running),
            info("nginx", ServiceStatus::Stopped),
        ];
        let rows = catalog(&services, &removed(&["nginx"]));
        let php = &rows[0];
        assert!(php.running && php.shown && php.serves_sites);
        let nginx = &rows[1];
        assert!(!nginx.running && !nginx.shown && nginx.serves_sites);
    }

    #[test]
    fn only_listed_services_can_be_removed() {
        let (ctx, _) = Ctx::for_test(ServiceManager::new(vec![
            fake("php", true),
            fake("php-8.2.0", true),
            fake("dev-shop", true),
        ]));
        for id in ["nope", "php-8.2.0", "dev-shop"] {
            let err = set_shown(&ctx, id, false, Actor::Ui).unwrap_err();
            assert!(
                matches!(&err, AppError::ServiceNotFound { available, .. } if available == &["PHP (php)"]),
                "{err:?}"
            );
        }
        assert!(hidden(&ctx.settings).is_empty());
        assert!(ctx.activity.after(0).is_empty());
    }

    /// Removing a running service stops it (and its pooled versions) under
    /// their keys, saves the change, and records all of it.
    #[test]
    fn removing_a_running_service_stops_it_and_records_why() {
        let php = fake("php", true);
        let pooled = fake("php-8.2.0", true);
        let (ctx, sink) = Ctx::for_test(ServiceManager::new(vec![php.clone(), pooled.clone()]));

        let rows = set_shown(&ctx, "PHP", false, Actor::Ui).unwrap();

        assert!(!php.is_running() && !pooled.is_running());
        assert_eq!(hidden(&ctx.settings), ["php"]);
        assert!(!rows[0].shown);
        let actions: Vec<(String, String)> = ctx
            .activity
            .after(0)
            .into_iter()
            .map(|e| (e.action, e.target))
            .collect();
        assert_eq!(
            actions,
            [
                ("stop".to_string(), "php".to_string()),
                ("stop".to_string(), "php-8.2.0".to_string()),
                ("hide".to_string(), "php".to_string()),
            ]
        );
        // A stop by removing isn't the Services page's Stop: not reported.
        assert!(sink.telemetry().is_empty());

        set_shown(&ctx, "php", true, Actor::Ui).unwrap();
        assert!(hidden(&ctx.settings).is_empty());
    }
}
