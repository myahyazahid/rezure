//! What's going on in Rezure right now, in one read: what `rezure://status`
//! holds (TahapMCP-07) and what the `get_status` tool will answer
//! (TahapMCP-08). Reads only — no rescan of the projects, no reload.

use serde::Serialize;

use super::access::Level;
use super::changes::who;
use super::jobs::Jobs;
use crate::services::ctx::Ctx;
use crate::services::ops_lock::being;
use crate::services::progress::Status as Progress;
use crate::services::share::{self, ActiveShare};
use crate::services::ServiceStatus;
use crate::services::{composer, db_profiles, dev_servers, lifecycle, node, php, postgres};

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
    /// Who's at it right now, if anyone: "being started by the user, in
    /// Rezure". Another action on it waits or is turned away until then.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub busy: Option<String>,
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
        running_dev_servers,
        shares: share::active(),
        jobs: running,
    }
}
