//! The live state behind remote connections: which ones exist, which one
//! the Databases page is reading, and which client binary can speak to it.
//!
//! Mirrors `services::db_profiles`' shape — a process-wide
//! `OnceLock<Mutex<_>>` persisted on every mutation — so the two halves of
//! the switcher behave the same way.
//!
//! The one thing this module does *not* do is touch the local server.
//! Selecting a remote connection leaves `mysqld` running on whatever
//! profile it was already serving: there is nothing to stop, nothing to
//! roll back, and switching back is instant. That asymmetry with
//! `db_profiles::set_active` is deliberate, not an oversight.

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, OnceLock};

use serde::Serialize;

use super::activity::{Actor, Change, Domain};
use super::ctx::Ctx;
use super::db_engine::{self, Engine, SERVER_EXE};
use super::db_profiles;
use super::lifecycle;
use super::mssql_localdb;
use super::odbc;
use super::ops_lock::OpsGuard;
use super::postgres;
use super::resolve;
use super::secrets;
use super::tunnel;
use crate::config::connections::{
    self, Connection, ConnectionStore, NewConnection, ServerKind, SshAuth, SshTunnel, TlsMode,
};
use crate::utils::error::AppError;

fn store_cell() -> &'static Mutex<ConnectionStore> {
    static STORE: OnceLock<Mutex<ConnectionStore>> = OnceLock::new();
    STORE.get_or_init(|| {
        Mutex::new(connections::load().unwrap_or_else(|err| {
            // A store that won't parse is reported once and then treated as
            // empty *in memory only* — nothing here overwrites the file, so
            // the user still has it to fix.
            log::error!("could not read connections.json: {err}");
            ConnectionStore::default()
        }))
    })
}

/// A poisoned lock means a previous caller panicked mid-mutation. The store
/// is a plain data structure with no invariant spanning two fields, so the
/// contents are still coherent — recovering beats taking the app down.
fn store() -> MutexGuard<'static, ConnectionStore> {
    store_cell().lock().unwrap_or_else(|e| e.into_inner())
}

fn persist(store: &ConnectionStore) {
    if let Err(err) = connections::save(store) {
        log::warn!("could not persist connections: {err}");
    }
}

/// The remote connection currently being read, or `None` when the Databases
/// page is looking at the local server.
pub fn active() -> Option<Connection> {
    store().active().cloned()
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionStatus {
    #[serde(flatten)]
    pub connection: Connection,
    pub active: bool,
    /// Whether a client that can talk to this server is installed — a MySQL
    /// or MariaDB build for a MySQL-family server, the ODBC Driver (and, for
    /// Rezure's own instance, LocalDB itself) for SQL Server. Resolved per
    /// row so the switcher can grey one out and say why, rather than letting
    /// the selection fail later.
    pub client_available: bool,
    /// Whether a password is known — saved in Credential Manager, or
    /// entered earlier this session — or none is needed at all (Windows
    /// Authentication). Drives the "unlock" prompt.
    pub has_password: bool,
}

/// Whether `connection` signs in without a password Rezure has to supply:
/// Windows Authentication, or Rezure's own PostgreSQL, which trusts every
/// local connection.
pub fn needs_no_password(connection: &Connection) -> bool {
    match connection.kind {
        ServerKind::Sqlserver => connection.windows_auth,
        ServerKind::Postgres => connection.managed,
        ServerKind::Mysql => false,
    }
}

/// The `host` of every saved SQL Server connection that is reached directly.
///
/// For `mssql_discovery`, to stop offering an instance that's already there.
/// Tunnelled connections are left out: their host is the address *on the SSH
/// server* (nearly always `127.0.0.1`), which says nothing about this machine.
pub fn saved_sqlserver_hosts() -> Vec<String> {
    store()
        .connections
        .iter()
        .filter(|c| c.kind == ServerKind::Sqlserver && c.ssh.is_none())
        .map(|c| c.host.clone())
        .collect()
}

pub fn list() -> Vec<ConnectionStatus> {
    let store = store();
    let active_id = store.active_id.clone();
    // Asked once for the whole list: each answer is a call into the ODBC
    // driver manager or a folder scan, and they can't differ between rows.
    let odbc_installed = odbc::is_installed();
    let localdb_installed = mssql_localdb::is_installed();
    let psql_installed = postgres::client_bin_dir().is_ok();
    store
        .connections
        .iter()
        .map(|connection| ConnectionStatus {
            active: Some(&connection.id) == active_id.as_ref(),
            client_available: match connection.kind {
                ServerKind::Mysql => client_dir(connection.engine).is_ok(),
                ServerKind::Sqlserver => {
                    odbc_installed && (!connection.managed || localdb_installed)
                }
                ServerKind::Postgres => psql_installed,
            },
            has_password: needs_no_password(connection)
                || secrets::resolve(&connection.id).is_some(),
            connection: connection.clone(),
        })
        .collect()
}

/// A client binary that can be pointed at a remote server.
///
/// Carries the engine and version it came from, not just the folder,
/// because the flags differ between them: TLS is `--ssl-mode` on MySQL and
/// `--ssl` on MariaDB, and two of `mysqldump`'s remote-safety options exist
/// only on MySQL 8. Guessing either produces an "unknown option" failure
/// with nothing pointing at the cause.
#[derive(Debug, Clone)]
pub struct ClientBuild {
    pub dir: PathBuf,
    pub engine: Engine,
    pub version: String,
}

impl ClientBuild {
    /// Whether this is a MySQL 8-or-newer client, which is where
    /// `--skip-column-statistics` and `--set-gtid-purged` appear.
    pub fn is_mysql_8_or_newer(&self) -> bool {
        self.engine == Engine::MySql
            && self
                .version
                .split('.')
                .next()
                .and_then(|major| major.parse::<u32>().ok())
                .is_some_and(|major| major >= 8)
    }
}

/// The client binaries to use for a server running `engine`.
///
/// Prefers a build of the same engine, then falls back to the other one.
/// The fallback exists because a MariaDB client speaks to a MySQL server
/// perfectly well — `mysql_native_password` natively, and MySQL 8's
/// `caching_sha2_password` through the plugin MariaDB ships beside it
/// (`Conn::plugin_dir` points the client at it). Refusing outright would
/// block a working setup on a machine that only ever installed one engine.
/// Where it still doesn't work the client says so itself, and that message
/// is more useful than a guess made here.
pub fn client_dir(engine: Engine) -> Result<ClientBuild, AppError> {
    let other = match engine {
        Engine::MySql => Engine::MariaDb,
        Engine::MariaDb => Engine::MySql,
    };

    for candidate in [engine, other] {
        for runtime in db_profiles::installed_binaries(candidate) {
            let Some(dir) = runtime.exe.parent() else {
                continue;
            };
            if dir.join(db_engine::CLIENT_EXE).is_file() {
                return Ok(ClientBuild {
                    dir: dir.to_path_buf(),
                    engine: candidate,
                    version: runtime.version,
                });
            }
        }
    }

    Err(AppError::EngineBinaryMissing {
        engine: engine.label().to_string(),
        version: format!("any version providing {SERVER_EXE}"),
    })
}

/// Registers a connection and, when asked, files its password.
///
/// The password is saved *before* the connection is persisted so a
/// Credential Manager failure can't leave a saved connection whose password
/// silently went nowhere.
pub fn add(request: NewConnection, password: Option<String>) -> Result<Connection, AppError> {
    let NewConnection {
        name,
        host,
        port,
        user,
        kind,
        engine,
        windows_auth,
        trust_server_certificate,
        tls_mode,
        read_only,
        save_password,
        ssh,
    } = request;

    // Windows Authentication is a SQL Server idea; on a MySQL connection the
    // flag would only hide the user box for no reason.
    let windows_auth = windows_auth && kind == ServerKind::Sqlserver;
    let name = name.trim().to_string();
    let host = host.trim().to_string();
    let user = if windows_auth {
        String::new()
    } else {
        user.trim().to_string()
    };
    if name.is_empty() || host.is_empty() || (user.is_empty() && !windows_auth) {
        return Err(AppError::InvalidConnection(
            "a connection needs a name, a host and a user".to_string(),
        ));
    }
    // A named SQL Server instance (`host\SQLEXPRESS`) is found through SQL
    // Server Browser, so its port may be left empty. Everything else needs
    // one.
    if port == 0 && kind != ServerKind::Sqlserver {
        return Err(AppError::InvalidConnection(
            "a connection needs a port".to_string(),
        ));
    }

    let mut store = store();
    let ssh_host = ssh.as_ref().map(|s| s.host.clone());
    if let Some(existing) = store.endpoint_taken_by(&host, port, &user, ssh_host.as_deref(), None) {
        return Err(AppError::ConnectionAlreadyExists {
            endpoint: format!("{user}@{host}:{port}"),
            name: existing.name.clone(),
        });
    }

    let id = uuid::Uuid::new_v4().to_string();
    // A Windows-authenticated connection has no password to keep, and
    // filing one anyway would make it look like it does.
    let password = password.filter(|_| !windows_auth);
    match (&password, save_password) {
        (Some(password), true) => secrets::save(&id, password)?,
        (Some(password), false) => secrets::remember_for_session(&id, password),
        (None, _) => {}
    }

    let connection = Connection {
        id,
        name,
        host,
        port,
        user,
        kind,
        engine,
        windows_auth,
        trust_server_certificate,
        managed: false,
        tls_mode,
        read_only,
        save_password: save_password && password.is_some(),
        ssh,
        last_used_at: None,
    };
    store.connections.push(connection.clone());
    persist(&store);
    Ok(connection)
}

/// Replaces the password for an existing connection — the "unlock" path for
/// one saved without its password, and the way to correct a wrong one.
pub fn set_password(id: &str, password: &str, save: bool) -> Result<(), AppError> {
    let mut store = store();
    let index = store
        .connections
        .iter()
        .position(|c| c.id == id)
        .ok_or_else(|| missing(&store, id))?;

    if save {
        secrets::save(id, password)?;
    } else {
        // Drop any previously saved copy: the user has just said this
        // password shouldn't be persisted, and leaving a stale one in
        // Credential Manager would keep being picked up ahead of it.
        secrets::forget(id);
        secrets::remember_for_session(id, password);
    }
    store.connections[index].save_password = save;
    persist(&store);
    Ok(())
}

/// The connection `query` names: its id, or its name ignoring case. For
/// input that didn't come from the connection list — see
/// `services::resolve`.
pub fn resolve(query: &str) -> Result<Connection, AppError> {
    resolve_among(query, &store().connections)
}

fn resolve_among(query: &str, connections: &[Connection]) -> Result<Connection, AppError> {
    let choices = connections
        .iter()
        .map(|c| resolve::Choice::new(c.id.clone(), c.name.clone(), c.clone()))
        .collect();
    resolve::by_name("connection", query, choices, |id, available| {
        AppError::ConnectionNotFound { id, available }
    })
}

/// The error for `id` naming none of `store`'s connections, listing them.
fn missing(store: &ConnectionStore, id: &str) -> AppError {
    AppError::ConnectionNotFound {
        id: id.to_string(),
        available: store
            .connections
            .iter()
            .map(|c| resolve::label(&c.id, &c.name))
            .collect(),
    }
}

pub fn remove(id: &str) -> Result<(), AppError> {
    let mut store = store();
    let index = store
        .connections
        .iter()
        .position(|c| c.id == id)
        .ok_or_else(|| missing(&store, id))?;
    if store.connections[index].managed {
        let owner = match store.connections[index].kind {
            ServerKind::Postgres => "PostgreSQL server",
            _ => "LocalDB instance",
        };
        return Err(AppError::InvalidConnection(format!(
            "\"{}\" is Rezure's own {owner} - it's listed for as long as that's installed",
            store.connections[index].name
        )));
    }

    store.connections.remove(index);
    // Selecting nothing means the local profile, which is always there —
    // so removing the active connection needs no replacement chosen.
    if store.active_id.as_deref() == Some(id) {
        store.active_id = None;
    }
    persist(&store);
    drop(store);

    // Both outlive the store entry otherwise: a credential nothing can ever
    // use again, and an `ssh.exe` still holding a forwarded port.
    secrets::forget(id);
    tunnel::close(id);
    Ok(())
}

/// Points the Databases page at a remote connection.
pub fn set_active(id: &str) -> Result<Connection, AppError> {
    let mut store = store();
    let index = store
        .connections
        .iter()
        .position(|c| c.id == id)
        .ok_or_else(|| missing(&store, id))?;

    store.connections[index].last_used_at = Some(connections::now_secs());
    store.active_id = Some(id.to_string());
    let connection = store.connections[index].clone();
    persist(&store);
    Ok(connection)
}

/// Points the Databases page back at the local server.
///
/// Called on its own, and also by a local profile switch — choosing a
/// datadir is the user saying they want to look at local data, and leaving
/// a remote connection selected would show them a list from another server
/// while the profile switcher underneath claims otherwise.
pub fn clear_active() {
    let mut store = store();
    if store.active_id.is_some() {
        store.active_id = None;
        persist(&store);
    }
}

/// Adds the connection to Rezure's own LocalDB instance, once LocalDB is
/// installed and if it isn't there already.
///
/// A connection rather than a local profile: a profile is a datadir one
/// `mysqld` is pointed at, and LocalDB has no such thing. Seeded rather than
/// left to the user, because there is exactly one right way to reach it —
/// `(localdb)\Rezure`, Windows Authentication — and nothing to ask.
///
/// Called at startup and right after LocalDB is installed. Returns whether
/// the store changed — see [`settle_managed`]. Also creates the instance
/// itself if it's missing — see `mssql_localdb::ensure_created` for why that
/// can't wait for Start.
pub fn ensure_localdb() -> bool {
    if !mssql_localdb::is_installed() {
        return false;
    }
    if let Err(err) = mssql_localdb::ensure_created() {
        log::warn!("could not create the LocalDB instance: {err}");
    }
    settle_managed(Connection {
        id: uuid::Uuid::new_v4().to_string(),
        name: mssql_localdb::SERVICE_NAME.to_string(),
        host: mssql_localdb::SERVER_ADDRESS.to_string(),
        port: 0,
        user: String::new(),
        kind: ServerKind::Sqlserver,
        // Unused for SQL Server; any value reads back the same.
        engine: Engine::MariaDb,
        windows_auth: true,
        // Not needed: ODBC Driver 18 reaches LocalDB over its named pipe
        // with its default encryption and no certificate complaint (checked
        // by `mssql::tests::print_localdb_encryption_behaviour`).
        trust_server_certificate: false,
        managed: true,
        tls_mode: TlsMode::Preferred,
        read_only: false,
        save_password: false,
        ssh: None,
        last_used_at: None,
    })
}

/// The connection to Rezure's own PostgreSQL service, once a version is
/// installed — what user management and the app-connection helpers act on,
/// whichever server the Databases page happens to be reading.
pub fn managed_postgres() -> Option<Connection> {
    store()
        .connections
        .iter()
        .find(|c| c.managed && c.kind == ServerKind::Postgres)
        .cloned()
}

/// Adds the connection to Rezure's own PostgreSQL service, once a version is
/// installed and if it isn't there already — the same reasoning as
/// [`ensure_localdb`]: there's one right way to reach it (`127.0.0.1:5432`,
/// `postgres`, no password) and nothing to ask.
///
/// Called at startup and right after a PostgreSQL install. Returns whether
/// the store changed — see [`settle_managed`].
pub fn ensure_postgres() -> bool {
    if !postgres::is_installed() {
        return false;
    }
    settle_managed(Connection {
        id: uuid::Uuid::new_v4().to_string(),
        name: postgres::SERVICE_NAME.to_string(),
        host: postgres::HOST.to_string(),
        port: postgres::PORT,
        user: postgres::SUPERUSER.to_string(),
        kind: ServerKind::Postgres,
        // Unused for PostgreSQL; any value reads back the same.
        engine: Engine::MariaDb,
        windows_auth: false,
        trust_server_certificate: false,
        managed: true,
        // The local server is bootstrapped without TLS; asking for it would
        // only cost a round trip before falling back.
        tls_mode: TlsMode::Disabled,
        read_only: false,
        save_password: false,
        ssh: None,
        last_used_at: None,
    })
}

/// Puts `seed` — the connection to a server Rezure runs — in the store
/// exactly once, repairing or dropping copies a build from before `kind` and
/// `managed` existed left behind (`ConnectionStore::settle_managed` has the
/// rules), then clears what was keyed by the ids it touched. Returns whether
/// the store changed.
fn settle_managed(seed: Connection) -> bool {
    let name = seed.name.clone();
    let mut store = store();
    let settled = store.settle_managed(seed);
    if !settled.changed() {
        return false;
    }
    persist(&store);
    drop(store);

    if settled.added {
        log::info!("added a connection for Rezure's {name}");
    }
    // Rezure's own servers sign in without a password, so whatever was
    // filed for a repaired entry while it read as MySQL is now dead weight.
    if let Some(id) = &settled.repaired {
        secrets::forget(id);
        log::info!("repaired the saved connection for Rezure's {name}");
    }
    for id in &settled.dropped {
        secrets::forget(id);
        tunnel::close(id);
        log::info!("removed a stale duplicate of the connection for Rezure's {name}");
    }
    true
}

// ------------------------------------------------------------------ actions

/// The key for the saved connections and which one the Databases page is
/// pointed at (`connections.json`, and the passwords filed beside it).
pub const CONNECTIONS_KEY: &str = "config:connections";

/// The add-connection form, as one payload — the frontend sends it under a
/// single `request` key, matching `add_db_profile`.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionRequest {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub user: String,
    /// Absent for a passwordless server; never stored in `connections.json`
    /// either way — see `services::secrets`.
    pub password: Option<String>,
    /// Absent from forms older than SQL Server support: MySQL-family.
    pub kind: Option<ServerKind>,
    pub engine: Engine,
    /// SQL Server only — see `config::connections::Connection`.
    pub windows_auth: Option<bool>,
    pub trust_server_certificate: Option<bool>,
    pub tls_mode: Option<TlsMode>,
    pub read_only: Option<bool>,
    pub save_password: Option<bool>,
    /// Present when the database is only reachable through an SSH forward.
    /// `host`/`port` above are then resolved on the SSH server.
    pub ssh: Option<SshTunnel>,
    /// Only sent when the tunnel authenticates with a password. Stored
    /// beside the database password, under its own Credential Manager key.
    pub ssh_password: Option<String>,
}

/// What selecting a target left the Databases page looking at.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetResult {
    pub connections: Vec<ConnectionStatus>,
    /// The name of what's now being read, for the switcher's notice.
    pub label: String,
    pub remote: bool,
}

fn take(ctx: &Ctx, actor: &Actor, operation: &str) -> Result<OpsGuard, AppError> {
    ctx.ops.acquire(
        &[CONNECTIONS_KEY],
        actor.clone(),
        operation,
        lifecycle::mode_for(actor),
    )
}

fn record<T>(ctx: &Ctx, actor: Actor, operation: &str, target: &str, result: &Result<T, AppError>) {
    lifecycle::record(ctx, actor, Domain::Connections, operation, target, result);
}

/// Connects to a server that isn't saved yet and reports its version.
///
/// Runs against the form's values rather than a stored connection, which is
/// the point: it answers "will this work" before the user commits to it, and
/// every remote failure mode surfaces here first. Saves nothing. Blocks for
/// as long as the network takes.
pub fn test(request: &ConnectionRequest) -> Result<String, AppError> {
    match request.kind {
        Some(ServerKind::Sqlserver) => super::mssql::probe(super::mssql::Probe {
            host: &request.host,
            port: request.port,
            user: &request.user,
            password: request.password.as_deref(),
            windows_auth: request.windows_auth.unwrap_or(false),
            tls: request.tls_mode.unwrap_or_default(),
            trust_server_certificate: request.trust_server_certificate.unwrap_or(false),
            ssh: request.ssh.as_ref(),
            ssh_password: request.ssh_password.as_deref(),
        }),
        Some(ServerKind::Postgres) => {
            super::postgres_client::probe(super::postgres_client::Probe {
                host: &request.host,
                port: request.port,
                user: &request.user,
                password: request.password.as_deref(),
                tls: request.tls_mode.unwrap_or_default(),
                ssh: request.ssh.as_ref(),
                ssh_password: request.ssh_password.as_deref(),
            })
        }
        _ => super::database::probe(super::database::Probe {
            host: &request.host,
            port: request.port,
            user: &request.user,
            password: request.password.as_deref(),
            engine: request.engine,
            tls: request.tls_mode.unwrap_or_default(),
            ssh: request.ssh.as_ref(),
            ssh_password: request.ssh_password.as_deref(),
        }),
    }
}

/// What the connection actions read and write: the saved connections
/// (`connections.json`) and Credential Manager. [`SavedConnections`] is the
/// real thing; a test swaps in its own, so the actions' order, keys and
/// activity can be checked without touching either.
trait ConnectionSystem {
    fn resolve(&self, query: &str) -> Result<Connection, AppError>;
    fn add(&self, request: NewConnection, password: Option<String>)
        -> Result<Connection, AppError>;
    fn save_ssh_password(&self, connection_id: &str, password: &str) -> Result<(), AppError>;
    fn remove(&self, id: &str) -> Result<(), AppError>;
    fn set_password(&self, id: &str, password: &str, save: bool) -> Result<(), AppError>;
    fn set_active(&self, id: &str) -> Result<Connection, AppError>;
    fn clear_active(&self);
    fn list(&self) -> Vec<ConnectionStatus>;
    /// What the Databases page reads when it isn't on a saved connection.
    fn local_label(&self) -> String;
}

/// The saved connections and Credential Manager, through the functions
/// above.
struct SavedConnections;

impl ConnectionSystem for SavedConnections {
    fn resolve(&self, query: &str) -> Result<Connection, AppError> {
        resolve(query)
    }
    fn add(
        &self,
        request: NewConnection,
        password: Option<String>,
    ) -> Result<Connection, AppError> {
        add(request, password)
    }
    fn save_ssh_password(&self, connection_id: &str, password: &str) -> Result<(), AppError> {
        secrets::save(&secrets::ssh_id(connection_id), password)
    }
    fn remove(&self, id: &str) -> Result<(), AppError> {
        remove(id)
    }
    fn set_password(&self, id: &str, password: &str, save: bool) -> Result<(), AppError> {
        set_password(id, password, save)
    }
    fn set_active(&self, id: &str) -> Result<Connection, AppError> {
        set_active(id)
    }
    fn clear_active(&self) {
        clear_active()
    }
    fn list(&self) -> Vec<ConnectionStatus> {
        list()
    }
    fn local_label(&self) -> String {
        db_profiles::active()
            .map(|profile| profile.name)
            .unwrap_or_else(|| "the local server".to_string())
    }
}

/// Saves the connection `request` describes, with its passwords filed in
/// Credential Manager, and returns every connection. Writes to the server
/// are refused by default — see `config::connections::Connection::read_only`.
pub fn add_connection(
    ctx: &Ctx,
    request: ConnectionRequest,
    actor: Actor,
) -> Result<Vec<ConnectionStatus>, AppError> {
    add_connection_on(ctx, &SavedConnections, request, actor)
}

fn add_connection_on(
    ctx: &Ctx,
    system: &dyn ConnectionSystem,
    request: ConnectionRequest,
    actor: Actor,
) -> Result<Vec<ConnectionStatus>, AppError> {
    let name = request.name.clone();
    let held = take(ctx, &actor, "add")?;
    let result = save_new(system, request);
    drop(held);
    record(ctx, actor, "add", &name, &result);
    result?;
    Ok(system.list())
}

fn save_new(system: &dyn ConnectionSystem, request: ConnectionRequest) -> Result<(), AppError> {
    let needs_ssh_password = matches!(
        request.ssh.as_ref().map(|ssh| &ssh.auth),
        Some(SshAuth::Password)
    );
    let ssh_password = request.ssh_password.clone();

    let connection = system.add(
        NewConnection {
            name: request.name,
            host: request.host,
            port: request.port,
            user: request.user,
            kind: request.kind.unwrap_or_default(),
            engine: request.engine,
            windows_auth: request.windows_auth.unwrap_or(false),
            trust_server_certificate: request.trust_server_certificate.unwrap_or(false),
            tls_mode: request.tls_mode.unwrap_or_default(),
            read_only: request.read_only.unwrap_or(true),
            save_password: request.save_password.unwrap_or(false),
            ssh: request.ssh,
        },
        request.password,
    )?;

    // Filed only after the connection exists, because the id it is keyed by
    // is generated there. A Credential Manager failure at this point leaves
    // a saved connection whose tunnel will ask for its password again —
    // recoverable, unlike a password filed under an id nothing refers to.
    if needs_ssh_password {
        if let Some(password) = ssh_password.filter(|p| !p.is_empty()) {
            system.save_ssh_password(&connection.id, &password)?;
        }
    }
    Ok(())
}

/// Forgets the saved connection `query` names, and its passwords, and
/// returns every connection left.
pub fn remove_connection(
    ctx: &Ctx,
    query: &str,
    actor: Actor,
) -> Result<Vec<ConnectionStatus>, AppError> {
    remove_connection_on(ctx, &SavedConnections, query, actor)
}

fn remove_connection_on(
    ctx: &Ctx,
    system: &dyn ConnectionSystem,
    query: &str,
    actor: Actor,
) -> Result<Vec<ConnectionStatus>, AppError> {
    let connection = system.resolve(query)?;
    let held = take(ctx, &actor, "remove")?;
    let result = system.remove(&connection.id);
    drop(held);
    record(ctx, actor, "remove", &connection.id, &result);
    result?;
    Ok(system.list())
}

/// Supplies (or corrects) the password for the saved connection `query`
/// names — the "unlock" path for one whose password was never persisted.
/// The activity says a password was set, never what it is.
pub fn set_connection_password(
    ctx: &Ctx,
    query: &str,
    password: &str,
    save: bool,
    actor: Actor,
) -> Result<Vec<ConnectionStatus>, AppError> {
    set_connection_password_on(ctx, &SavedConnections, query, password, save, actor)
}

fn set_connection_password_on(
    ctx: &Ctx,
    system: &dyn ConnectionSystem,
    query: &str,
    password: &str,
    save: bool,
    actor: Actor,
) -> Result<Vec<ConnectionStatus>, AppError> {
    let connection = system.resolve(query)?;
    let held = take(ctx, &actor, "set_password")?;
    let result = system.set_password(&connection.id, password, save);
    drop(held);
    record(ctx, actor, "set_password", &connection.id, &result);
    result?;
    Ok(system.list())
}

/// Points the Databases page at the saved connection `query` names.
///
/// Unlike a local profile switch there is nothing to stop, start or roll
/// back: the local server keeps running on whatever datadir it was already
/// serving, so this can't fail halfway and leave the user with no database.
pub fn use_connection(ctx: &Ctx, query: &str, actor: Actor) -> Result<TargetResult, AppError> {
    use_connection_on(ctx, &SavedConnections, query, actor)
}

fn use_connection_on(
    ctx: &Ctx,
    system: &dyn ConnectionSystem,
    query: &str,
    actor: Actor,
) -> Result<TargetResult, AppError> {
    let connection = system.resolve(query)?;
    let held = take(ctx, &actor, "use")?;
    let result = system.set_active(&connection.id);
    drop(held);
    record(ctx, actor, "use", &connection.id, &result);
    let connection = result?;
    Ok(TargetResult {
        connections: system.list(),
        label: connection.name,
        remote: true,
    })
}

/// Points the Databases page back at the local server.
pub fn use_local(ctx: &Ctx, actor: Actor) -> Result<TargetResult, AppError> {
    use_local_on(ctx, &SavedConnections, actor)
}

fn use_local_on(
    ctx: &Ctx,
    system: &dyn ConnectionSystem,
    actor: Actor,
) -> Result<TargetResult, AppError> {
    let held = take(ctx, &actor, "use_local")?;
    system.clear_active();
    drop(held);
    ctx.record_activity(Change::new(
        actor,
        Domain::Connections,
        "use_local",
        "local",
    ));
    Ok(TargetResult {
        connections: system.list(),
        label: system.local_label(),
        remote: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved(id: &str, name: &str) -> Connection {
        Connection {
            id: id.to_string(),
            name: name.to_string(),
            host: "db.example.test".to_string(),
            port: 3306,
            user: "app".to_string(),
            kind: ServerKind::Mysql,
            engine: Engine::MySql,
            windows_auth: false,
            trust_server_certificate: false,
            managed: false,
            tls_mode: TlsMode::default(),
            read_only: true,
            save_password: false,
            ssh: None,
            last_used_at: None,
        }
    }

    #[test]
    fn a_connection_resolves_by_id_or_name_and_lists_them_otherwise() {
        let saved = [
            saved("c-1", "Staging"),
            saved("c-2", "Production"),
            saved("c-3", "staging"),
        ];

        assert_eq!(resolve_among("c-2", &saved).unwrap().id, "c-2");
        assert_eq!(resolve_among("PRODUCTION", &saved).unwrap().id, "c-2");

        let err = resolve_among("qa", &saved).unwrap_err();
        assert_eq!(
            err.to_string(),
            "connection not found: qa - choose one of: Staging (c-1), Production (c-2), staging (c-3)"
        );
        // Two saved as "staging" in different case: which is meant isn't
        // guessed.
        assert!(matches!(
            resolve_among("Staging", &saved),
            Err(AppError::Ambiguous { .. })
        ));
    }

    /// The connection actions against a store of their own: what they write,
    /// in which order, whether `config:connections` is held while they do,
    /// and what they record.
    mod actions {
        use std::sync::Mutex;

        use super::*;
        use crate::services::activity::{Entry, Outcome};
        use crate::services::ops_lock::{Mode, OpsLock};
        use crate::services::ServiceManager;
        use crate::utils::sync::lock;

        struct FakeConnections {
            ops: OpsLock,
            calls: Mutex<Vec<String>>,
            fail_add: bool,
        }

        impl FakeConnections {
            fn new(ctx: &Ctx) -> Self {
                Self {
                    ops: ctx.ops.clone(),
                    calls: Mutex::new(Vec::new()),
                    fail_add: false,
                }
            }

            /// Logs `call`, marked `(held)` when the store's key is held.
            fn log(&self, call: String) {
                let held = self.ops.holder(CONNECTIONS_KEY).is_some();
                let call = if held { format!("{call} (held)") } else { call };
                lock(&self.calls).push(call);
            }

            fn calls(&self) -> Vec<String> {
                lock(&self.calls).clone()
            }
        }

        impl ConnectionSystem for FakeConnections {
            fn resolve(&self, query: &str) -> Result<Connection, AppError> {
                resolve_among(query, &[saved("c-1", "Staging")])
            }
            fn add(
                &self,
                request: NewConnection,
                _password: Option<String>,
            ) -> Result<Connection, AppError> {
                self.log(format!("add {}", request.name));
                if self.fail_add {
                    return Err(AppError::Io("disk full".to_string()));
                }
                Ok(saved("c-9", &request.name))
            }
            fn save_ssh_password(&self, connection_id: &str, _: &str) -> Result<(), AppError> {
                self.log(format!("ssh password {connection_id}"));
                Ok(())
            }
            fn remove(&self, id: &str) -> Result<(), AppError> {
                self.log(format!("remove {id}"));
                Ok(())
            }
            fn set_password(&self, id: &str, _: &str, save: bool) -> Result<(), AppError> {
                self.log(format!("set password {id} save={save}"));
                Ok(())
            }
            fn set_active(&self, id: &str) -> Result<Connection, AppError> {
                self.log(format!("set active {id}"));
                Ok(saved(id, "Staging"))
            }
            fn clear_active(&self) {
                self.log("clear active".to_string());
            }
            fn list(&self) -> Vec<ConnectionStatus> {
                self.log("list".to_string());
                Vec::new()
            }
            fn local_label(&self) -> String {
                "Main".to_string()
            }
        }

        fn setup() -> (Ctx, FakeConnections) {
            let (ctx, _) = Ctx::for_test(ServiceManager::new(Vec::new()));
            let fake = FakeConnections::new(&ctx);
            (ctx, fake)
        }

        fn request(ssh_password: Option<&str>) -> ConnectionRequest {
            ConnectionRequest {
                name: "Staging".to_string(),
                host: "db.example.test".to_string(),
                port: 3306,
                user: "app".to_string(),
                password: Some("db-secret".to_string()),
                kind: None,
                engine: Engine::MySql,
                windows_auth: None,
                trust_server_certificate: None,
                tls_mode: None,
                read_only: None,
                save_password: Some(true),
                ssh: ssh_password.map(|_| SshTunnel {
                    host: "bastion.example.test".to_string(),
                    port: 22,
                    user: "me".to_string(),
                    auth: SshAuth::Password,
                }),
                ssh_password: ssh_password.map(str::to_string),
            }
        }

        /// Each entry as `action target done|failed`, plus the whole stream
        /// as JSON, to check no secret made it in.
        fn recorded(ctx: &Ctx) -> (Vec<String>, String) {
            let entries: Vec<Entry> = ctx.activity.after(0);
            let json = serde_json::to_string(&entries).unwrap();
            let lines = entries
                .iter()
                .map(|entry| {
                    assert_eq!(entry.domain, Domain::Connections);
                    let outcome = match entry.outcome {
                        Outcome::Done => "done",
                        Outcome::Failed { .. } => "failed",
                    };
                    format!("{} {} {outcome}", entry.action, entry.target)
                })
                .collect();
            (lines, json)
        }

        #[test]
        fn adding_files_the_connection_then_its_ssh_password_under_the_key() {
            let (ctx, fake) = setup();

            add_connection_on(&ctx, &fake, request(Some("ssh-secret")), Actor::Ui).unwrap();

            assert_eq!(
                fake.calls(),
                ["add Staging (held)", "ssh password c-9 (held)", "list"]
            );
            let (lines, json) = recorded(&ctx);
            assert_eq!(lines, ["add Staging done"]);
            assert!(
                !json.contains("db-secret") && !json.contains("ssh-secret"),
                "{json}"
            );
        }

        #[test]
        fn a_failed_add_is_recorded_and_files_no_ssh_password() {
            let (ctx, mut fake) = setup();
            fake.fail_add = true;

            let err = add_connection_on(&ctx, &fake, request(Some("ssh-secret")), Actor::Ui);

            assert!(matches!(err, Err(AppError::Io(_))));
            assert_eq!(fake.calls(), ["add Staging (held)"]);
            assert_eq!(recorded(&ctx).0, ["add Staging failed"]);
        }

        #[test]
        fn actions_on_a_saved_connection_resolve_it_and_record_its_id() {
            let (ctx, fake) = setup();

            remove_connection_on(&ctx, &fake, "staging", Actor::Ui).unwrap();
            set_connection_password_on(&ctx, &fake, "Staging", "pw-secret", false, Actor::Ui)
                .unwrap();
            let used = use_connection_on(&ctx, &fake, "c-1", Actor::Ui).unwrap();

            assert_eq!(
                fake.calls(),
                [
                    "remove c-1 (held)",
                    "list",
                    "set password c-1 save=false (held)",
                    "list",
                    "set active c-1 (held)",
                    "list",
                ]
            );
            assert_eq!(used.label, "Staging");
            assert!(used.remote);
            let (lines, json) = recorded(&ctx);
            assert_eq!(
                lines,
                ["remove c-1 done", "set_password c-1 done", "use c-1 done"]
            );
            assert!(!json.contains("pw-secret"), "{json}");
        }

        #[test]
        fn going_back_to_the_local_server_clears_the_choice_under_the_key() {
            let (ctx, fake) = setup();

            let local = use_local_on(&ctx, &fake, Actor::Ui).unwrap();

            assert_eq!(fake.calls(), ["clear active (held)", "list"]);
            assert_eq!(local.label, "Main");
            assert!(!local.remote);
            assert_eq!(recorded(&ctx).0, ["use_local local done"]);
        }

        #[test]
        fn an_unknown_connection_is_refused_before_anything_is_written() {
            let (ctx, fake) = setup();

            let err = remove_connection_on(&ctx, &fake, "qa", Actor::Ui).unwrap_err();

            assert!(
                matches!(err, AppError::ConnectionNotFound { .. }),
                "{err:?}"
            );
            assert!(fake.calls().is_empty());
            assert!(ctx.activity.after(0).is_empty());
        }

        #[test]
        fn a_busy_store_turns_mcp_away_without_touching_it() {
            let (ctx, fake) = setup();
            let _held = ctx
                .ops
                .acquire(&[CONNECTIONS_KEY], Actor::Ui, "add", Mode::Try)
                .unwrap();
            let mcp = Actor::Mcp {
                client: "test".to_string(),
            };

            let err = use_local_on(&ctx, &fake, mcp).unwrap_err();

            assert!(matches!(err, AppError::ServiceBusy { .. }), "{err:?}");
            assert!(fake.calls().is_empty());
            assert!(ctx.activity.after(0).is_empty());
        }
    }
}
