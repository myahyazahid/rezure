//! What the project actions do to the world outside Rezure's own state:
//! scanning the project folders, writing nginx's vhost files, reloading
//! nginx, and sending a folder to the Recycle Bin.
//!
//! Behind a trait so the actions can be tested without touching the
//! machine's `www`, the real nginx config or the bin: the app uses [`Nginx`],
//! a test [`FakeHosting`], which records what it was asked.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::db::projects::ProjectInfo;
use crate::services::vhosts::{self, VhostSync};
use crate::utils::error::AppError;

/// Picks a port block per wanted PHP version — `ServiceManager::sync_php_pool`
/// in the app — for [`Hosting::write_vhosts`].
pub type PoolResolver<'a> = &'a dyn Fn(&BTreeSet<String>) -> BTreeMap<String, u16>;

/// The project actions' way to the outside world.
pub trait Hosting: Send + Sync {
    /// Every project on disk — `www` and linked folders.
    fn scan(&self) -> Result<Vec<ProjectInfo>, AppError>;

    /// Brings the vhost files up to date with the scan and the PHP pins —
    /// see `vhosts::sync_vhosts`.
    fn write_vhosts(
        &self,
        php_versions: &HashMap<String, Option<String>>,
        pool: PoolResolver<'_>,
    ) -> Result<VhostSync, AppError>;

    /// Has a running nginx pick up the vhost files.
    fn reload_nginx(&self) -> Result<(), AppError>;

    /// Sends a `www` project's folder to the Recycle Bin — see
    /// `projects::trash_folder`.
    fn trash(&self, id: &str) -> Result<(), AppError>;
}

/// The app's [`Hosting`]: the real scan, vhost files, nginx and bin.
pub struct Nginx;

impl Hosting for Nginx {
    fn scan(&self) -> Result<Vec<ProjectInfo>, AppError> {
        super::scan_projects()
    }

    fn write_vhosts(
        &self,
        php_versions: &HashMap<String, Option<String>>,
        pool: PoolResolver<'_>,
    ) -> Result<VhostSync, AppError> {
        vhosts::sync_vhosts(php_versions, |wanted| pool(wanted))
    }

    fn reload_nginx(&self) -> Result<(), AppError> {
        vhosts::reload()
    }

    fn trash(&self, id: &str) -> Result<(), AppError> {
        super::trash_folder(id)
    }
}

/// A test's [`Hosting`]: serves a fixed project list, writes nothing, and
/// logs every call (`scan`, `write_vhosts`, `reload_nginx`, `trash:<id>`)
/// in order, for the test to check.
#[cfg(test)]
#[derive(Default)]
pub struct FakeHosting {
    pub projects: std::sync::Mutex<Vec<ProjectInfo>>,
    /// What `write_vhosts` reports: whether a vhost file changed.
    pub changed: std::sync::atomic::AtomicBool,
    /// Every call, in order. A test can push its own entries (a service's
    /// stop, say) to check what came first.
    pub log: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}

#[cfg(test)]
impl FakeHosting {
    pub fn with(projects: Vec<ProjectInfo>) -> Self {
        Self {
            projects: std::sync::Mutex::new(projects),
            ..Self::default()
        }
    }

    pub fn calls(&self) -> Vec<String> {
        crate::utils::sync::lock(&self.log).clone()
    }

    fn note(&self, call: String) {
        crate::utils::sync::lock(&self.log).push(call);
    }
}

#[cfg(test)]
impl Hosting for FakeHosting {
    fn scan(&self) -> Result<Vec<ProjectInfo>, AppError> {
        self.note("scan".to_string());
        Ok(crate::utils::sync::lock(&self.projects).clone())
    }

    fn write_vhosts(
        &self,
        _php_versions: &HashMap<String, Option<String>>,
        pool: PoolResolver<'_>,
    ) -> Result<VhostSync, AppError> {
        self.note("write_vhosts".to_string());
        pool(&BTreeSet::new());
        let projects = crate::utils::sync::lock(&self.projects).clone();
        Ok(VhostSync {
            active: projects.len(),
            projects,
            changed: self.changed.load(std::sync::atomic::Ordering::SeqCst),
        })
    }

    fn reload_nginx(&self) -> Result<(), AppError> {
        self.note("reload_nginx".to_string());
        Ok(())
    }

    fn trash(&self, id: &str) -> Result<(), AppError> {
        self.note(format!("trash:{id}"));
        crate::utils::sync::lock(&self.projects).retain(|p| p.id != id);
        Ok(())
    }
}
