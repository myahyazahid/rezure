//! Installing and removing versions, the way every install shares: one
//! `install:<package>@<version>` key in `ops_lock`, a `Progress` of its own,
//! and an activity entry with who asked (TahapFND-09).
//!
//! The installs themselves stay where they were (`php::install`,
//! `node_catalog::install`, …); the action functions next to them
//! (`php::install_version`, …) run them through [`run`].

use std::future::Future;

use crate::services::activity::{Actor, Domain};
use crate::services::binaries::{self, BinaryStatus};
use crate::services::ctx::Ctx;
use crate::services::ops_lock::Mode;
use crate::services::progress::Progress;
use crate::services::{connections, lifecycle, localdb_bridge, msi, postgres, postgres_catalog};
use crate::utils::error::AppError;

/// The key for installing or removing one version of one package.
pub fn install_key(package: &str, version: &str) -> String {
    format!("install:{package}@{version}")
}

/// Runs `install` — handed a fresh `Progress` for `actor` — holding
/// `package`@`version`'s key, and records how it went under `domain`.
///
/// The key is taken in try mode for every caller: a second install of the
/// same version while one is downloading is turned away with
/// `AppError::ServiceBusy`, saying whose it is, rather than downloading it
/// twice.
pub async fn run<T, F, Fut>(
    ctx: &Ctx,
    package: &str,
    version: &str,
    domain: Domain,
    actor: Actor,
    install: F,
) -> Result<T, AppError>
where
    F: FnOnce(Progress) -> Fut,
    Fut: Future<Output = Result<T, AppError>>,
{
    let held = ctx.ops.acquire(
        &[install_key(package, version)],
        actor.clone(),
        "install",
        Mode::Try,
    )?;
    let progress = ctx.progress(actor.clone());
    let result = install(progress.clone()).await;
    // So a progress bar for it closes, whoever started it (an install an AI
    // app started shows in the UI too).
    progress.finish(result.is_ok());
    drop(held);
    lifecycle::record(
        ctx,
        actor,
        domain,
        "install",
        &format!("{package} {version}"),
        &result,
    );
    result
}

/// [`run`] for a removal, which is quick and blocking: holds the same key,
/// so a version can't be removed while it's being installed.
pub fn remove<T>(
    ctx: &Ctx,
    package: &str,
    version: &str,
    domain: Domain,
    actor: Actor,
    remove: impl FnOnce() -> Result<T, AppError>,
) -> Result<T, AppError> {
    let held = ctx.ops.acquire(
        &[install_key(package, version)],
        actor.clone(),
        "remove",
        Mode::Try,
    )?;
    let result = remove();
    drop(held);
    lifecycle::record(
        ctx,
        actor,
        domain,
        "remove",
        &format!("{package} {version}"),
        &result,
    );
    result
}

/// Installs a package by id — for the Install button on a service card:
/// `postgres` (the newest PostgreSQL), one of the Windows installers in
/// `services::msi` (SQL Server LocalDB), or a portable zip from
/// `binaries::MANIFEST`. `accept_license` only matters for an installer, and
/// is only ever sent after the user ticked the box beside the license link.
///
/// A database that's only useful through a connection gets it at once,
/// rather than after the next restart.
pub async fn install_binary(
    ctx: &Ctx,
    id: &str,
    accept_license: bool,
    actor: Actor,
) -> Result<BinaryStatus, AppError> {
    if id == postgres::SERVICE_ID {
        let newest = postgres_catalog::newest()?;
        let version = run(
            ctx,
            "postgres",
            newest,
            Domain::Postgres,
            actor,
            |progress| async move { postgres_catalog::install_latest(&progress, id).await },
        )
        .await?;
        connections::ensure_postgres();
        return Ok(BinaryStatus {
            id: id.to_string(),
            name: postgres::SERVICE_NAME.to_string(),
            version,
            installed: true,
            license_url: None,
        });
    }
    let Some(package) = msi::find(id) else {
        let pkg = binaries::find(id)?;
        return run(
            ctx,
            pkg.id,
            pkg.version,
            Domain::Services,
            actor,
            |progress| async move { binaries::install(&progress, id).await },
        )
        .await;
    };
    run(
        ctx,
        package.id,
        package.version,
        Domain::LocalDb,
        actor,
        |progress| async move { msi::install(&progress, id, accept_license).await },
    )
    .await?;
    // Any LocalDB release counts. The bridge is what lets TCP-only clients
    // reach it, so it starts now too rather than on the next launch.
    if package.localdb_folder().is_some() {
        connections::ensure_localdb();
        localdb_bridge::start();
    }
    Ok(msi::status_of(package))
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::services::activity::Outcome;
    use crate::services::ServiceManager;

    fn ctx() -> Ctx {
        Ctx::for_test(ServiceManager::new(Vec::new())).0
    }

    fn block_on<F: Future>(future: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(future)
    }

    #[test]
    fn an_install_gets_its_own_progress_and_is_recorded() {
        let ctx = ctx();
        let seen = Arc::new(Mutex::new(None));

        let seen_in = Arc::clone(&seen);
        let version = block_on(run(
            &ctx,
            "php",
            "8.4.1",
            Domain::Php,
            Actor::Ui,
            |progress| async move {
                *seen_in.lock().unwrap() = Some(progress.actor().clone());
                Ok("8.4.1".to_string())
            },
        ))
        .unwrap();

        assert_eq!(version, "8.4.1");
        assert_eq!(*seen.lock().unwrap(), Some(Actor::Ui));
        let entry = &ctx.activity.after(0)[0];
        assert_eq!(
            (entry.domain, entry.action.as_str(), entry.target.as_str()),
            (Domain::Php, "install", "php 8.4.1")
        );
        assert!(ctx.ops.holder(&install_key("php", "8.4.1")).is_none());
    }

    /// The same version twice at once: the second is told whose it is.
    #[test]
    fn a_second_install_of_the_same_version_is_turned_away() {
        let ctx = ctx();
        let _first = ctx
            .ops
            .acquire(
                &[install_key("php", "8.4.1")],
                Actor::Ui,
                "install",
                Mode::Try,
            )
            .unwrap();

        let err = block_on(run(
            &ctx,
            "php",
            "8.4.1",
            Domain::Php,
            Actor::Mcp {
                client: "Claude".to_string(),
            },
            |_| async { Ok(()) },
        ))
        .unwrap_err();

        assert!(matches!(err, AppError::ServiceBusy { .. }), "{err:?}");
        // Another version is a different key.
        assert!(block_on(run(
            &ctx,
            "php",
            "8.3.20",
            Domain::Php,
            Actor::Ui,
            |_| async { Ok(()) }
        ))
        .is_ok());
    }

    #[test]
    fn a_failed_removal_is_recorded_with_why() {
        let ctx = ctx();

        let err = remove::<()>(&ctx, "php", "8.4.1", Domain::Php, Actor::Ui, || {
            Err(AppError::Io("in use".to_string()))
        })
        .unwrap_err();

        assert!(matches!(err, AppError::Io(_)));
        let entry = &ctx.activity.after(0)[0];
        assert_eq!(entry.action, "remove");
        assert!(
            matches!(&entry.outcome, Outcome::Failed { message } if message.contains("in use"))
        );
    }
}
