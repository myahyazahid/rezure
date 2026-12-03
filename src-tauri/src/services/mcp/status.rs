//! What's going on in Rezure right now, in one read: what `rezure://status`
//! holds (TahapMCP-07) and what the `get_status` tool will answer
//! (TahapMCP-08). Reads only — no rescan of the projects, no reload.
//!
//! Also how one service reads in a tool's answer ([`service_answer`]): what
//! an AI app can use (where it listens, which database engine it runs, what
//! its state means for the projects), not what the Services page draws.

use serde::Serialize;

use super::access::Level;
use super::changes::who;
use super::jobs::Jobs;
use crate::services::ctx::Ctx;
use crate::services::ops_lock::being;
use crate::services::progress::Status as Progress;
use crate::services::share::{self, ActiveShare};
use crate::services::{
    composer, db_profiles, dev_servers, doctor, lifecycle, node, php, postgres, projects, redis,
};
use crate::services::{ServiceInfo, ServiceStatus};
use crate::utils::error::AppError;

/// Rezure's web server's service id.
const WEB_SERVICE: &str = "nginx";

/// The most project URLs an answer lists; the rest are counted.
const MAX_URLS: usize = 20;

/// The summary.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub access_level: Level,
    /// The installed services the user hasn't hidden.
    pub services: Vec<ServiceRow>,
    /// The active version of each runtime, empty when none is installed.
    pub active_versions: ActiveVersions,
    /// The profile the MySQL/MariaDB server runs against.
    pub database_profile: Option<DbProfile>,
    /// What the services' states mean for the projects ("Nginx is running
    /// but PHP isn't…"). Left out when nothing's amiss.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    /// The projects whose dev server is running.
    pub running_dev_servers: Vec<String>,
    /// The projects being shared, and at what public address.
    pub shares: Vec<ActiveShare>,
    /// Every running MCP job, from any AI app.
    pub jobs: Vec<RunningJob>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceRow {
    pub id: String,
    pub name: String,
    pub status: ServiceStatus,
    pub version: String,
    pub port: u16,
    /// For Rezure's MySQL/MariaDB server, the engine its active profile
    /// runs ([`engine_of`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engine: Option<String>,
    /// Who's at it right now, if anyone: "being started by the user, in
    /// Rezure". Another action on it waits or is turned away until then.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub busy: Option<String>,
}

/// One service in a tool's answer: what it is and where it listens, without
/// the Services page's own fields (CPU history, worker counts, install ids,
/// web UI links).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceView {
    pub id: String,
    pub name: String,
    pub status: ServiceStatus,
    pub version: String,
    /// Every port it binds while running (one per worker for PHP).
    pub ports: Vec<u16>,
    /// How a service with no TCP port is reached: LocalDB's named pipe.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engine: Option<String>,
}

/// What a service tool answers with: the service after the action, what the
/// services' states now mean for the projects, and, once the web server is
/// up, where the projects open. Reads only.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceAnswer {
    pub service: ServiceView,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    /// The projects' URLs, when the service is Nginx and it's running.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_urls: Option<ProjectUrls>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectUrls {
    pub urls: Vec<String>,
    /// How many more there are than listed (see `list_projects`).
    #[serde(skip_serializing_if = "is_zero")]
    pub more: usize,
}

fn is_zero(count: &usize) -> bool {
    *count == 0
}

/// The engine Rezure's MySQL/MariaDB server runs, for service `id`: its id
/// is `mariadb` whichever engine the active profile is (a Laragon MySQL
/// datadir, say), and its name follows the engine, so this says it outright.
/// `None` for every other service.
pub fn engine_of(id: &str) -> Option<String> {
    (id == db_profiles::DB_SERVICE).then(|| {
        db_profiles::active()
            .map(|profile| profile.engine.label().to_string())
            .unwrap_or_else(|| "MySQL/MariaDB (no profile yet)".to_string())
    })
}

/// `info` as a tool's answer shows it.
pub fn service_view(info: ServiceInfo) -> ServiceView {
    ServiceView {
        engine: engine_of(&info.id),
        id: info.id,
        name: info.name,
        status: info.status,
        version: info.version,
        ports: info.ports,
        endpoint: info.endpoint,
    }
}

/// [`ServiceAnswer`] for `info`, the state a service action left it in.
pub fn service_answer(ctx: &Ctx, info: ServiceInfo) -> ServiceAnswer {
    let project_urls = (info.id == WEB_SERVICE && info.status == ServiceStatus::Running)
        .then(|| project_urls(ctx).ok())
        .flatten();
    ServiceAnswer {
        service: service_view(info),
        notes: serving_notes(ctx),
        project_urls,
    }
}

/// What the web server's and PHP's states mean for opening a project, in
/// words, so a failing `.test` URL isn't left for the AI app to guess at.
/// Empty when both run, or when either isn't installed.
pub fn serving_notes(ctx: &Ctx) -> Vec<String> {
    let status_of = |id: &str| {
        ctx.services
            .find(id)
            .ok()
            .map(|service| service.info())
            .filter(|info| info.installed)
            .map(|info| info.status)
    };
    let running = Some(ServiceStatus::Running);
    let (web, php) = (status_of(WEB_SERVICE), status_of(php::SERVICE_ID));
    if web.is_some() && web != running {
        return vec![
            "Nginx isn't running, so no project opens at its .test URL until it's started \
             (start_service nginx)."
                .to_string(),
        ];
    }
    if web == running && php.is_some() && php != running {
        return vec![
            "Nginx is running but PHP isn't: PHP projects (Laravel, WordPress, plain PHP) fail \
             to load until PHP is started (start_service php). Projects served by their own dev \
             server don't need it."
                .to_string(),
        ];
    }
    Vec::new()
}

/// The projects that need Redis when it isn't running, in words: their
/// queued jobs, cache and Horizon fail with "Connection refused", which
/// reads like a bug in the project. `None` when Redis runs, or when no
/// project uses it (`doctor::project_uses_redis`).
fn redis_note(ctx: &Ctx) -> Option<String> {
    let info = ctx.services.find(redis::SERVICE_ID).ok()?.info();
    if info.installed && info.status == ServiceStatus::Running {
        return None;
    }
    let needing: Vec<String> = projects::list(ctx)
        .ok()?
        .into_iter()
        .filter(|project| !project.missing)
        .filter(|project| doctor::project_uses_redis(std::path::Path::new(&project.path)))
        .map(|project| project.name)
        .collect();
    let named = match needing.as_slice() {
        [] => return None,
        [one] => format!("project {one} uses"),
        [first, rest @ ..] => format!("projects {first} and {} more use", rest.len()),
    };
    let fix = if info.installed {
        "start_service redis"
    } else {
        "install_version redis, then start_service redis"
    };
    Some(format!(
        "Redis isn't running, and {named} it (queues, cache, sessions or Horizon): its queued \
         jobs, cache and Horizon fail to connect until Redis is started ({fix})."
    ))
}

/// Where the projects Rezure serves open, at most [`MAX_URLS`].
fn project_urls(ctx: &Ctx) -> Result<ProjectUrls, AppError> {
    let urls: Vec<String> = projects::list(ctx)?
        .into_iter()
        .filter(|project| !project.missing && !project.domain_invalid)
        .map(|project| format!("http://{}", project.domain))
        .collect();
    let more = urls.len().saturating_sub(MAX_URLS);
    Ok(ProjectUrls {
        urls: urls.into_iter().take(MAX_URLS).collect(),
        more,
    })
}

#[derive(Debug, Clone, Serialize)]
pub struct ActiveVersions {
    pub php: String,
    pub node: String,
    pub composer: String,
    pub postgres: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DbProfile {
    pub id: String,
    pub name: String,
    pub engine: String,
    pub version: String,
    pub port: u16,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunningJob {
    pub job_id: String,
    pub tool: String,
    pub started_by: String,
    pub progress: Option<Progress>,
}

/// The summary as of now, at `level`.
pub fn summary(ctx: &Ctx, jobs: &Jobs, level: Level) -> Summary {
    let services = lifecycle::list_visible(ctx)
        .into_iter()
        .filter(|row| row.info.installed && !dev_servers::is_dev_service(&row.info.id))
        .map(|row| ServiceRow {
            busy: row
                .busy
                .map(|holder| format!("{} by {}", being(&holder.operation), who(&holder.actor))),
            engine: engine_of(&row.info.id),
            id: row.info.id,
            name: row.info.name,
            status: row.info.status,
            version: row.info.version,
            port: row.info.port,
        })
        .collect();
    let mut running_dev_servers: Vec<String> = dev_servers::statuses(ctx)
        .into_iter()
        .filter(|(_, status)| *status == ServiceStatus::Running)
        .map(|(project, _)| project)
        .collect();
    running_dev_servers.sort();
    let mut running: Vec<RunningJob> = jobs
        .running()
        .iter()
        .map(|job| {
            let view = job.view();
            RunningJob {
                job_id: view.job_id,
                tool: view.tool,
                started_by: who(job.actor()),
                progress: view.progress,
            }
        })
        .collect();
    running.sort_by(|a, b| a.job_id.cmp(&b.job_id));
    Summary {
        access_level: level,
        services,
        active_versions: ActiveVersions {
            php: php::active_id(),
            node: node::active_id(),
            composer: composer::active_id(),
            postgres: postgres::active_id(),
        },
        database_profile: db_profiles::active().map(|profile| DbProfile {
            id: profile.id,
            name: profile.name,
            engine: profile.engine.label().to_string(),
            version: profile.version,
            port: profile.port,
        }),
        notes: serving_notes(ctx)
            .into_iter()
            .chain(redis_note(ctx))
            .collect(),
        running_dev_servers,
        shares: share::active(),
        jobs: running,
    }
}
