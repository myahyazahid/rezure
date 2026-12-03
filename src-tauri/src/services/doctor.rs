//! Answers one question: does the PHP that will serve this project have the
//! extensions the project says it needs?
//!
//! Composer already knows the answer and refuses to install without it, but
//! only at install time and only in a terminal. Everything after that is
//! silent: a Laravel app missing `ext-intl` serves a blank 500 and writes the
//! real reason into `storage/logs/laravel.log`, which is the last place a user
//! looks. Reading `composer.json`'s `ext-*` requirements back against `php -m`
//! turns that into one line, before the browser is even opened.
//!
//! The PHP it asks is deliberately the *serving* one: the active version,
//! started with the same generated ini and the same environment
//! ([`php_ini::apply_process_env`]) the FastCGI service gets. Asking a
//! differently configured PHP would produce an answer that is true of nothing.
//!
//! It also asks one question no `composer.json` states: can that PHP verify
//! an HTTPS certificate at all? Without a CA bundle the answer is no, and the
//! symptom — cURL error 60 on the first outbound API call — lands far from
//! the cause. See [`TlsCheck`].
//!
//! And for a project whose `.env` says `DB_CONNECTION=sqlsrv`, whether the
//! three things SQL Server needs are all in place — see [`SqlServerSetup`].
//! A Laravel app on SQL Server declares none of them in `composer.json`, so
//! the extension check above can't catch any of it. The same for
//! `DB_CONNECTION=pgsql` and Rezure's own PostgreSQL — see [`PostgresSetup`].

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

use serde::Serialize;

use super::ctx::Ctx;
use super::localdb_health::{LocalDbHealth, SectorVerdict};
use super::php_path::{self, PhpPathStatus};
use super::ports::{self, HolderKind, PortHolder};
use super::process::MAILPIT_SMTP_PORT;
use super::{
    ca_bundle, db_profiles, mssql_localdb, odbc, php, php_ini, postgres, redis, ServiceInfo,
    ServiceStatus,
};
use crate::config::profiles::Profile;
use crate::utils::command::HiddenWindow;
use crate::utils::error::AppError;

/// One `ext-*` requirement, and whether the active PHP has it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionCheck {
    /// The name as `composer.json` spells it, without the `ext-` prefix.
    pub name: String,
    pub loaded: bool,
    /// True when only `require-dev` asks for it — missing is a smaller
    /// problem there, since the served app doesn't need it to run.
    pub dev_only: bool,
}

/// What a check found, for one project.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectDiagnosis {
    /// The PHP the answer is about — the active version, which is also the
    /// one serving the project.
    pub php_version: String,
    /// False when the project has no `composer.json`; there is then nothing
    /// to check, which is a result rather than an error.
    pub has_composer_json: bool,
    /// Every `ext-*` requirement found, in the order they read best: missing
    /// first, then dev-only, then satisfied.
    pub extensions: Vec<ExtensionCheck>,
    /// The names a user has to act on. Derived here rather than in the UI so
    /// that what counts as "a problem" — required, not dev-only, not loaded
    /// — is defined once, next to the data it is about.
    pub missing: Vec<String>,
    /// How the project's `.env` sends mail, when it's to an SMTP server meant
    /// to be on this machine — the case Mailpit catches. `None` for anything
    /// else (`log`, a real provider, no `.env`).
    pub mail: Option<MailSetup>,
    /// How the project reaches SQL Server, when its `.env` says it does.
    pub sql_server: Option<SqlServerSetup>,
    /// How the project reaches PostgreSQL, when its `.env` says it does.
    pub postgres: Option<PostgresSetup>,
    /// How the project reaches Redis, when its `.env` puts queues, cache or
    /// sessions there or it requires Horizon.
    pub redis: Option<RedisSetup>,
}

/// A project's Redis settings, checked against Rezure's own server.
///
/// The usual failures: no server running (Horizon exits with code 1, a
/// queued job throws "Connection refused"), Sail's `redis` hostname, and
/// Laravel's default `phpredis` client without PHP's `redis` extension
/// ("Class \"Redis\" not found").
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RedisSetup {
    /// What says the project uses Redis: the `.env` keys set to `redis`
    /// (`QUEUE_CONNECTION`, `CACHE_STORE`, ...) and `laravel/horizon` when
    /// `composer.json` requires it.
    pub used_by: Vec<String>,
    /// `REDIS_HOST` as written, or Laravel's default.
    pub host: String,
    /// False for `redis`, the Docker service name Laravel Sail writes.
    pub host_reachable: bool,
    /// `REDIS_PORT`, or Laravel's default (6379).
    pub port: u16,
    /// Whether `port` is the one Rezure's Redis listens on.
    pub port_matches: bool,
    /// `REDIS_CLIENT`, or Laravel's default (`phpredis`).
    pub client: String,
    /// PHP's `redis` extension is loaded in the PHP serving the project.
    /// Only `phpredis` needs it; `predis` is a Composer package.
    pub extension_loaded: bool,
    /// Filled in by the command layer, which is what knows about services.
    pub redis_installed: bool,
    pub redis_running: bool,
}

impl RedisSetup {
    /// The `phpredis` client is chosen and PHP can't load it.
    pub fn needs_extension(&self) -> bool {
        self.client.eq_ignore_ascii_case("phpredis") && !self.extension_loaded
    }
}

/// A project's PostgreSQL settings, checked against Rezure's own server.
///
/// `pdo_pgsql` ships with every PHP build but is off by default, which is
/// the usual first failure ("could not find driver"); the rest are the ways
/// a `.env` written for another setup misses Rezure's server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PostgresSetup {
    /// `DB_HOST` as written, or Laravel's own default.
    pub host: String,
    /// `DB_HOST` is this machine — so it's Rezure's PostgreSQL the project
    /// means to reach, and the checks below apply.
    pub uses_local: bool,
    /// `DB_PORT`, or Laravel's default (5432) when it's missing or empty.
    pub port: u16,
    /// `DB_USERNAME`, or Laravel's default (`root`).
    pub username: String,
    /// The username is a role Rezure's server has (`postgres` or `root`).
    /// Its authentication is `trust`, so any password is accepted.
    pub known_role: bool,
    /// `pdo_pgsql` is loaded in the PHP serving the project.
    pub driver_loaded: bool,
    /// Filled in by the command layer, which is what knows about services.
    pub postgres_installed: bool,
    pub postgres_running: bool,
}

/// A project's SQL Server settings, checked against what this machine has.
///
/// Each field is one of the ways a Laravel app on SQL Server fails with a
/// message that points somewhere else: a driver PHP doesn't have, a driver
/// *Windows* doesn't have (PHP loads `pdo_sqlsrv` happily without it), a
/// certificate ODBC Driver 18 won't accept, a port LocalDB doesn't listen on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SqlServerSetup {
    /// `DB_HOST` as written, or Laravel's own default when it's missing.
    pub host: String,
    /// `DB_HOST` is Rezure's LocalDB instance, `(localdb)\Rezure`.
    pub uses_localdb: bool,
    /// LocalDB answers on a named pipe, not a port — but Laravel appends
    /// `DB_PORT` (or its default, 1433) to the host whenever the value isn't
    /// empty, and then dials a TCP port nothing listens on. True when
    /// `DB_PORT` needs to be set to nothing.
    pub port_conflicts: bool,
    /// `trust_server_certificate` is switched on in the project — the
    /// `config/database.php` line uncommented *and* the env var true. Laravel
    /// ships the line commented out, so the env var alone does nothing.
    pub trust_configured: bool,
    /// `pdo_sqlsrv` is loaded in the PHP serving the project.
    pub driver_loaded: bool,
    /// The ODBC driver Windows has registered, if any.
    pub odbc_driver: Option<String>,
    /// That driver encrypts by default (18 and later).
    pub encrypts_by_default: bool,
    /// Filled in by the command layer, which is what knows about services.
    pub localdb_installed: bool,
    pub localdb_running: bool,
    /// The disk check from `services::localdb_health`, when the project uses
    /// Rezure's LocalDB and it's installed — a disk SQL Server can't run on
    /// is why such a project fails before any of the above matters.
    pub localdb_health: Option<LocalDbHealth>,
}

/// A project's local-SMTP mail settings, checked against Mailpit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MailSetup {
    /// `MAIL_HOST` as written.
    pub host: String,
    /// `MAIL_PORT`, when it's set to a number.
    pub port: Option<u16>,
    /// False for `mailpit` — the Docker service name Laravel Sail writes,
    /// which resolves inside Sail's network and nowhere else.
    pub host_reachable: bool,
    /// Whether `port` is the one Mailpit accepts mail on.
    pub port_matches: bool,
    /// Filled in by the command layer, which is what knows about services.
    pub mailpit_installed: bool,
    pub mailpit_running: bool,
}

/// The value of `key` in a `.env` file, read the way phpdotenv (Laravel's
/// loader) reads it for the plain cases: the first definition wins, an
/// optional `export ` prefix is ignored, surrounding quotes are dropped, and
/// an unquoted value ends at a ` #` comment.
pub(crate) fn env_value(env: &str, key: &str) -> Option<String> {
    env.lines().find_map(|line| {
        let line = line.trim();
        let line = line.strip_prefix("export ").unwrap_or(line);
        let (name, value) = line.split_once('=')?;
        if name.trim() != key {
            return None;
        }
        let value = value.trim();
        let unquoted = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .or_else(|| value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')));
        Some(match unquoted {
            Some(inner) => inner.to_string(),
            None => value
                .split(" #")
                .next()
                .unwrap_or_default()
                .trim()
                .to_string(),
        })
    })
}

/// Reads a project's `.env` for mail sent to a local SMTP server. Only the
/// `smtp` mailer on a local host (or Sail's `mailpit` hostname) counts —
/// `log`, `array` and real providers are deliberate choices with nothing to
/// fix. `MAIL_DRIVER` is what Laravel called the setting before 7.x.
pub fn mail_setup(env: &str) -> Option<MailSetup> {
    let mailer = env_value(env, "MAIL_MAILER").or_else(|| env_value(env, "MAIL_DRIVER"))?;
    if !mailer.eq_ignore_ascii_case("smtp") {
        return None;
    }
    let host = env_value(env, "MAIL_HOST")?;
    let host_reachable = match host.to_ascii_lowercase().as_str() {
        "127.0.0.1" | "localhost" | "::1" => true,
        "mailpit" => false,
        _ => return None,
    };
    let port = env_value(env, "MAIL_PORT").and_then(|port| port.parse().ok());
    Some(MailSetup {
        host,
        port,
        host_reachable,
        port_matches: port == Some(MAILPIT_SMTP_PORT),
        mailpit_installed: false,
        mailpit_running: false,
    })
}

/// Whether a `.env` value reads as true the way Laravel's `env()` does.
fn truthy(value: Option<String>) -> bool {
    value.is_some_and(|v| {
        matches!(
            v.to_ascii_lowercase().as_str(),
            "true" | "(true)" | "1" | "yes"
        )
    })
}

/// Whether `config/database.php` has its `trust_server_certificate` line
/// switched on — any line that *starts* with the key, which a commented-out
/// one doesn't.
fn trust_line_enabled(database_config: &str) -> bool {
    database_config.lines().any(|line| {
        let line = line.trim_start();
        line.starts_with("'trust_server_certificate'")
            || line.starts_with("\"trust_server_certificate\"")
    })
}

/// Reads a project's SQL Server settings from its `.env` and, when it has
/// one, `config/database.php`. `None` unless `DB_CONNECTION=sqlsrv`.
///
/// Only what the files say — the facts about this machine are filled in by
/// [`diagnose`].
pub fn sql_server_setup(env: &str, database_config: Option<&str>) -> Option<SqlServerSetup> {
    let connection = env_value(env, "DB_CONNECTION")?;
    if !connection.eq_ignore_ascii_case("sqlsrv") {
        return None;
    }
    let host = env_value(env, "DB_HOST").unwrap_or_else(|| "localhost".to_string());
    let uses_localdb = host.eq_ignore_ascii_case(mssql_localdb::SERVER_ADDRESS);
    let port_conflicts = uses_localdb && !matches!(env_value(env, "DB_PORT").as_deref(), Some(""));
    let trust_configured = truthy(env_value(env, "DB_TRUST_SERVER_CERTIFICATE"))
        && database_config.is_some_and(trust_line_enabled);
    Some(SqlServerSetup {
        host,
        uses_localdb,
        port_conflicts,
        trust_configured,
        driver_loaded: false,
        odbc_driver: None,
        encrypts_by_default: false,
        localdb_installed: false,
        localdb_running: false,
        localdb_health: None,
    })
}

/// Reads a project's PostgreSQL settings from its `.env`. `None` unless
/// `DB_CONNECTION=pgsql`. Defaults are Laravel's own `config/database.php`
/// ones.
pub fn postgres_setup(env: &str) -> Option<PostgresSetup> {
    let connection = env_value(env, "DB_CONNECTION")?;
    if !connection.eq_ignore_ascii_case("pgsql") {
        return None;
    }
    let host = env_value(env, "DB_HOST")
        .filter(|host| !host.is_empty())
        .unwrap_or_else(|| "127.0.0.1".to_string());
    let uses_local = matches!(
        host.to_ascii_lowercase().as_str(),
        "127.0.0.1" | "localhost" | "::1"
    );
    let port = env_value(env, "DB_PORT")
        .and_then(|port| port.parse().ok())
        .unwrap_or(postgres::PORT);
    let username = env_value(env, "DB_USERNAME")
        .filter(|user| !user.is_empty())
        .unwrap_or_else(|| postgres::APP_ROLE.to_string());
    let known_role = [postgres::SUPERUSER, postgres::APP_ROLE].contains(&username.as_str());
    Some(PostgresSetup {
        host,
        uses_local,
        port,
        username,
        known_role,
        driver_loaded: false,
        postgres_installed: false,
        postgres_running: false,
    })
}

/// The `.env` keys whose value `redis` sends that part of Laravel to Redis.
/// `CACHE_DRIVER` and `BROADCAST_DRIVER` are what Laravel called the cache
/// and broadcast settings before 11.x.
const REDIS_ENV_KEYS: [&str; 6] = [
    "QUEUE_CONNECTION",
    "CACHE_STORE",
    "CACHE_DRIVER",
    "SESSION_DRIVER",
    "BROADCAST_CONNECTION",
    "BROADCAST_DRIVER",
];

/// The Composer package that only runs against Redis.
const HORIZON_PACKAGE: &str = "laravel/horizon";

/// Whether `composer.json` requires `package`, for the app or for dev.
fn composer_requires(composer_json: &str, package: &str) -> bool {
    let Ok(root) = serde_json::from_str::<serde_json::Value>(composer_json) else {
        return false;
    };
    ["require", "require-dev"].iter().any(|section| {
        root.get(section)
            .and_then(|value| value.as_object())
            .is_some_and(|map| map.contains_key(package))
    })
}

/// Reads a project's Redis settings from its `.env` (and whether its
/// `composer.json` requires Horizon). `None` when nothing uses Redis, or
/// when `REDIS_HOST` is a server elsewhere — a deliberate choice with
/// nothing on this machine to fix. Defaults are Laravel's own
/// `config/database.php` ones.
pub fn redis_setup(env: &str, composer_json: Option<&str>) -> Option<RedisSetup> {
    let mut used_by: Vec<String> = REDIS_ENV_KEYS
        .iter()
        .filter(|key| env_value(env, key).is_some_and(|v| v.eq_ignore_ascii_case("redis")))
        .map(|key| key.to_string())
        .collect();
    if composer_json.is_some_and(|json| composer_requires(json, HORIZON_PACKAGE)) {
        used_by.push(HORIZON_PACKAGE.to_string());
    }
    if used_by.is_empty() {
        return None;
    }
    let host = env_value(env, "REDIS_HOST")
        .filter(|host| !host.is_empty())
        .unwrap_or_else(|| "127.0.0.1".to_string());
    let host_reachable = match host.to_ascii_lowercase().as_str() {
        "127.0.0.1" | "localhost" | "::1" => true,
        "redis" => false,
        _ => return None,
    };
    let port = env_value(env, "REDIS_PORT")
        .and_then(|port| port.parse().ok())
        .unwrap_or(redis::PORT);
    let client = env_value(env, "REDIS_CLIENT")
        .filter(|client| !client.is_empty())
        .unwrap_or_else(|| "phpredis".to_string());
    Some(RedisSetup {
        used_by,
        host,
        host_reachable,
        port,
        port_matches: port == redis::PORT,
        client,
        extension_loaded: false,
        redis_installed: false,
        redis_running: false,
    })
}

/// Whether the project in `project_dir` uses a Redis on this machine, by
/// [`redis_setup`]'s rule. Reads two small files and spawns nothing, so it's
/// cheap enough to ask of every project.
pub fn project_uses_redis(project_dir: &Path) -> bool {
    let Ok(env) = std::fs::read_to_string(project_dir.join(".env")) else {
        return false;
    };
    let composer_json = std::fs::read_to_string(project_dir.join("composer.json")).ok();
    redis_setup(&env, composer_json.as_deref()).is_some()
}

/// What an outbound HTTPS request from the serving PHP ran into.
///
/// A separate check from [`diagnose`], not a field of it: it's about the PHP,
/// not the project — a WordPress site with no `composer.json` breaks on it
/// just the same — and it waits on the network, which the extension check
/// shouldn't have to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TlsOutcome {
    /// The certificate verified.
    Verified,
    /// The connection worked but the certificate couldn't be verified — the
    /// cURL error 60 case, almost always a missing or stale CA bundle.
    Untrusted,
    /// Never got as far as a certificate (offline, DNS, a firewall). Says
    /// nothing about the bundle either way.
    Unreachable,
    /// Couldn't be tested: `curl` isn't loaded, or PHP didn't run.
    Unavailable,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TlsCheck {
    /// Whether `etc/cacert.pem` exists — reported on its own because it's
    /// the fix, and it's knowable even when the network test is not.
    pub bundle_installed: bool,
    pub outcome: TlsOutcome,
    /// cURL's own message, for anything but [`TlsOutcome::Verified`].
    pub detail: Option<String>,
}

/// Where the HTTPS test goes. Packagist because it's what Composer talks to
/// first — a PHP that can't reach it can't install anything either.
const TLS_PROBE_URL: &str = "https://repo.packagist.org/packages.json";

/// Prints `<curl errno> <curl error>`, or `nocurl`. No double quotes, so it
/// passes through Windows argument quoting untouched. `{url}` is replaced
/// with [`TLS_PROBE_URL`].
const TLS_PROBE_SCRIPT: &str = "if (!function_exists('curl_init')) { echo 'nocurl'; exit; } \
    $c = curl_init('{url}'); \
    curl_setopt_array($c, [CURLOPT_NOBODY => true, CURLOPT_CONNECTTIMEOUT => 4, CURLOPT_TIMEOUT => 6]); \
    curl_exec($c); \
    echo curl_errno($c), ' ', curl_error($c);";

/// cURL error codes that mean "reached the server, didn't trust it":
/// 60 `CURLE_PEER_FAILED_VERIFICATION`, 77 `CURLE_SSL_CACERT_BADFILE`.
const UNTRUSTED_CODES: [u32; 2] = [60, 77];

/// Reads the probe's output into an outcome and, unless it verified, why.
fn classify_tls(output: &str) -> (TlsOutcome, Option<String>) {
    let output = output.trim();
    if output == "nocurl" {
        return (
            TlsOutcome::Unavailable,
            Some("the curl extension isn't loaded".to_string()),
        );
    }
    let (code, message) = output.split_once(' ').unwrap_or((output, ""));
    let message = Some(message.trim().to_string()).filter(|m| !m.is_empty());
    match code.parse::<u32>() {
        Ok(0) => (TlsOutcome::Verified, None),
        Ok(code) if UNTRUSTED_CODES.contains(&code) => (TlsOutcome::Untrusted, message),
        Ok(_) => (TlsOutcome::Unreachable, message),
        Err(_) => (
            TlsOutcome::Unavailable,
            Some(format!("unexpected output from PHP: {output}")),
        ),
    }
}

/// Runs the HTTPS probe under the serving configuration. Never an error:
/// whatever goes wrong is itself the finding.
fn check_tls(php_exe: &Path) -> TlsCheck {
    let script = TLS_PROBE_SCRIPT.replace("{url}", TLS_PROBE_URL);
    let ran = serving_php(php_exe).and_then(|mut cmd| {
        cmd.arg("-r")
            .arg(&script)
            .output()
            .map_err(|e| AppError::Io(format!("could not run {}: {e}", php_exe.display())))
    });
    let (outcome, detail) = match ran {
        Ok(output) => classify_tls(&String::from_utf8_lossy(&output.stdout)),
        Err(err) => (TlsOutcome::Unavailable, Some(err.to_string())),
    };
    TlsCheck {
        bundle_installed: ca_bundle::installed().is_some(),
        outcome,
        detail,
    }
}

/// [`check_tls`] against the active PHP — the one serving every project that
/// doesn't pin its own version.
pub fn check_active_tls() -> Result<TlsCheck, AppError> {
    Ok(check_tls(&php::active_exe()?))
}

/// The subset of `extensions` the served app actually breaks without.
fn missing_from(extensions: &[ExtensionCheck]) -> Vec<String> {
    extensions
        .iter()
        .filter(|check| !check.loaded && !check.dev_only)
        .map(|check| check.name.clone())
        .collect()
}

/// Folds the spellings that mean the same extension onto one key.
///
/// `composer.json` says `ext-zend-opcache` where `php -m` prints
/// `Zend OPcache`, and `ext-pdo_mysql` matches `pdo_mysql` only once case
/// stops mattering. Dropping case, spaces, hyphens and underscores makes
/// every one of those pairs compare equal.
fn normalize(name: &str) -> String {
    name.chars()
        .filter(|c| !matches!(c, '-' | '_' | ' '))
        .flat_map(char::to_lowercase)
        .collect()
}

/// The `ext-*` keys in a `composer.json`, paired with whether the only place
/// asking for them is `require-dev`.
///
/// Malformed JSON returns nothing rather than an error: this runs on a file
/// the user is free to be mid-edit in, and "couldn't tell" is a better answer
/// there than a failed check.
fn required_extensions(composer_json: &str) -> Vec<(String, bool)> {
    let Ok(root) = serde_json::from_str::<serde_json::Value>(composer_json) else {
        return Vec::new();
    };

    let names = |section: &str| -> BTreeSet<String> {
        root.get(section)
            .and_then(|value| value.as_object())
            .map(|map| {
                map.keys()
                    .filter_map(|key| key.strip_prefix("ext-"))
                    .filter(|name| !name.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    };

    let required = names("require");
    let dev = names("require-dev");

    let mut all: Vec<(String, bool)> = required
        .iter()
        .map(|name| (name.clone(), false))
        .chain(
            dev.into_iter()
                .filter(|name| !required.contains(name))
                .map(|name| (name, true)),
        )
        .collect();
    all.sort_by(|a, b| a.0.cmp(&b.0));
    all
}

/// The module names `php -m` prints, minus its section headers.
fn parse_modules(output: &str) -> BTreeSet<String> {
    output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('['))
        .map(normalize)
        .collect()
}

/// `php_exe` set up exactly the way a served request's PHP is — the
/// generated ini and the same environment — ready for its arguments.
fn serving_php(php_exe: &Path) -> Result<Command, AppError> {
    let ini_path = php_ini::ensure_php_ini(php_exe)?;
    let mut cmd = Command::new(php_exe);
    php_ini::apply_process_env(&mut cmd, php_exe)?;
    cmd.arg("-c").arg(&ini_path).hidden();
    Ok(cmd)
}

/// Runs `php -m` under exactly the configuration a served request gets.
fn loaded_modules(php_exe: &Path) -> Result<BTreeSet<String>, AppError> {
    let output = serving_php(php_exe)?
        .arg("-m")
        .output()
        .map_err(|e| AppError::Io(format!("could not run {}: {e}", php_exe.display())))?;

    if !output.status.success() {
        return Err(AppError::Io(format!(
            "{} -m failed: {}",
            php_exe.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }

    Ok(parse_modules(&String::from_utf8_lossy(&output.stdout)))
}

/// Checks the project with this id — the same id the Projects page lists.
///
/// Resolved through the same scan every other project action goes through,
/// so a stale id from the UI is refused here rather than reading whatever
/// folder happens to be at a path the frontend supplied.
pub fn diagnose_project(id: &str) -> Result<ProjectDiagnosis, AppError> {
    let project = super::projects::find(id)?;

    diagnose(Path::new(&project.path))
}

/// Checks one project folder against the active PHP.
pub fn diagnose(project_dir: &Path) -> Result<ProjectDiagnosis, AppError> {
    let php_exe = php::active_exe()?;
    let php_version = php::active_id();
    let env = std::fs::read_to_string(project_dir.join(".env")).ok();
    let mail = env.as_deref().and_then(mail_setup);
    let mut sql_server = env.as_deref().and_then(|env| {
        let config = std::fs::read_to_string(project_dir.join("config").join("database.php")).ok();
        sql_server_setup(env, config.as_deref())
    });
    let mut postgres = env.as_deref().and_then(postgres_setup);

    let composer_json = std::fs::read_to_string(project_dir.join("composer.json")).ok();
    let mut redis = env
        .as_deref()
        .and_then(|env| redis_setup(env, composer_json.as_deref()));
    let required = composer_json
        .as_deref()
        .map(required_extensions)
        .unwrap_or_default();

    // Nothing to ask PHP about, so don't pay for the process.
    let loaded =
        if required.is_empty() && sql_server.is_none() && postgres.is_none() && redis.is_none() {
            BTreeSet::new()
        } else {
            loaded_modules(&php_exe)?
        };

    if let Some(setup) = sql_server.as_mut() {
        let driver = odbc::detect();
        setup.driver_loaded = loaded.contains(&normalize("pdo_sqlsrv"));
        setup.encrypts_by_default = driver.as_ref().is_some_and(|d| d.encrypts_by_default());
        setup.odbc_driver = driver.map(|d| d.name);
    }
    if let Some(setup) = postgres.as_mut() {
        setup.driver_loaded = loaded.contains(&normalize("pdo_pgsql"));
    }
    if let Some(setup) = redis.as_mut() {
        setup.extension_loaded = loaded.contains(&normalize("redis"));
    }

    if composer_json.is_none() || required.is_empty() {
        return Ok(ProjectDiagnosis {
            php_version,
            has_composer_json: composer_json.is_some(),
            extensions: Vec::new(),
            missing: Vec::new(),
            mail,
            sql_server,
            postgres,
            redis,
        });
    }

    let mut extensions: Vec<ExtensionCheck> = required
        .into_iter()
        .map(|(name, dev_only)| ExtensionCheck {
            loaded: loaded.contains(&normalize(&name)),
            name,
            dev_only,
        })
        .collect();

    // Whatever needs acting on comes first: a list that opens with the two
    // broken ones gets read, a list that buries them under twelve satisfied
    // ones gets skimmed.
    extensions.sort_by_key(|check| (check.loaded, check.dev_only));

    Ok(ProjectDiagnosis {
        php_version,
        has_composer_json: true,
        missing: missing_from(&extensions),
        extensions,
        mail,
        sql_server,
        postgres,
        redis,
    })
}

/// What a project needs that isn't there, for the project `project` names:
/// its `ext-*` requirements against the active PHP (spawns `php -m`, so
/// blocks), and — where the project mails a local SMTP server, uses SQL
/// Server LocalDB, PostgreSQL or Redis — whether Rezure's own service for that is
/// installed and running. The project side comes from its files; the
/// service side from `ctx`. Changes nothing.
pub fn check_project(ctx: &Ctx, project: &str) -> Result<ProjectDiagnosis, AppError> {
    let project = super::projects::resolve(ctx, project)?;
    let mut diagnosis = diagnose(Path::new(&project.path))?;
    if let (Some(mail), Ok(mailpit)) = (diagnosis.mail.as_mut(), ctx.services.find("mailpit")) {
        let info = mailpit.info();
        mail.mailpit_installed = info.installed;
        mail.mailpit_running = info.status == ServiceStatus::Running;
    }
    if let (Some(sql_server), Ok(localdb)) = (
        diagnosis.sql_server.as_mut(),
        ctx.services.find(mssql_localdb::SERVICE_ID),
    ) {
        let info = localdb.info();
        sql_server.localdb_installed = info.installed;
        sql_server.localdb_running = info.status == ServiceStatus::Running;
        if sql_server.uses_localdb && info.installed {
            sql_server.localdb_health = Some(super::localdb_health::check());
        }
    }
    if let (Some(setup), Ok(service)) = (
        diagnosis.postgres.as_mut(),
        ctx.services.find(postgres::SERVICE_ID),
    ) {
        let info = service.info();
        setup.postgres_installed = info.installed;
        setup.postgres_running = info.status == ServiceStatus::Running;
    }
    if let (Some(setup), Ok(service)) = (
        diagnosis.redis.as_mut(),
        ctx.services.find(redis::SERVICE_ID),
    ) {
        let info = service.info();
        setup.redis_installed = info.installed;
        setup.redis_running = info.status == ServiceStatus::Running;
    }
    Ok(diagnosis)
}

// ------------------------------------------------------------- the machine
//
// `check_project` asks about one project. [`machine`] asks about Rezure as a
// whole — what an AI troubleshooting "nothing works" (`run_doctor` over MCP)
// and a health check need first: which services run, who holds their ports,
// whether PHP can reach HTTPS, LocalDB's disk, the PATH link and the
// database profile. Every part that can't be read becomes a finding rather
// than an error for the whole report.

/// How much a [`Finding`] matters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Severity {
    /// Something won't work until it's dealt with.
    Error,
    /// Works for now, but worth fixing.
    Warning,
    /// Worth knowing, nothing to fix.
    Info,
}

/// One thing [`machine`] found, in words.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Finding {
    pub severity: Severity,
    /// What it's about: a service id, `tls`, `localdb`, `path`, `database`.
    pub area: String,
    pub message: String,
}

impl Finding {
    fn new(severity: Severity, area: &str, message: impl Into<String>) -> Self {
        Self {
            severity,
            area: area.to_string(),
            message: message.into(),
        }
    }
}

/// One port a service binds, and whoever is listening on it right now.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PortCheck {
    pub port: u16,
    pub holder: Option<PortHolder>,
}

/// One service, as [`machine`] reports it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceCheck {
    pub id: String,
    pub name: String,
    pub status: ServiceStatus,
    pub installed: bool,
    /// Every port it binds while running — empty for one reached another
    /// way (LocalDB's named pipe).
    pub ports: Vec<PortCheck>,
}

/// Rezure as a whole, for troubleshooting. Built by [`machine`].
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MachineReport {
    pub services: Vec<ServiceCheck>,
    /// Whether the active PHP can verify an HTTPS certificate. `None` when
    /// it couldn't be asked (a finding says why).
    pub tls: Option<TlsCheck>,
    /// LocalDB's disk check. `None` when LocalDB isn't installed.
    pub localdb: Option<LocalDbHealth>,
    /// Rezure's PHP on the user's PATH. `None` when it couldn't be read.
    pub php_path: Option<PhpPathStatus>,
    /// The database profile the MySQL-family server runs against.
    pub db_profile: Option<Profile>,
    /// What's wrong or worth knowing, most serious first.
    pub findings: Vec<Finding>,
}

/// Checks Rezure as a whole — see [`MachineReport`]. Reads only: it starts,
/// stops and writes nothing. Waits on the network for a few seconds at most
/// (the TLS probe), so call it off the async runtime.
pub fn machine(ctx: &Ctx) -> MachineReport {
    let infos: Vec<ServiceInfo> = ctx
        .services
        .list()
        .into_iter()
        .filter(|info| info.installed)
        .collect();
    let wanted: Vec<u16> = infos.iter().flat_map(service_ports).collect();
    let holders = ports::holders(&wanted);
    let services = infos
        .into_iter()
        .map(|info| ServiceCheck {
            ports: service_ports(&info)
                .into_iter()
                .map(|port| PortCheck {
                    port,
                    holder: holders
                        .iter()
                        .find(|(held, _)| *held == port)
                        .and_then(|(_, holder)| holder.clone()),
                })
                .collect(),
            id: info.id,
            name: info.name,
            status: info.status,
            installed: info.installed,
        })
        .collect::<Vec<_>>();

    let localdb_installed = services
        .iter()
        .any(|service| service.id == mssql_localdb::SERVICE_ID);
    let parts = Parts {
        tls: check_active_tls(),
        localdb: localdb_installed.then(super::localdb_health::check),
        php_path: php_path::status(),
        db_profile: db_profiles::active(),
    };
    report(services, parts)
}

/// What [`machine`] read besides the services, each as it came back.
struct Parts {
    tls: Result<TlsCheck, AppError>,
    localdb: Option<LocalDbHealth>,
    php_path: Result<PhpPathStatus, AppError>,
    db_profile: Option<Profile>,
}

/// The ports a service binds: all of them for a multi-port one, its one
/// port otherwise, none for one with no TCP port.
fn service_ports(info: &ServiceInfo) -> Vec<u16> {
    if !info.ports.is_empty() {
        info.ports.clone()
    } else if info.port != 0 {
        vec![info.port]
    } else {
        Vec::new()
    }
}

/// Puts the report together and works out its findings. Pure, so the rules
/// are tested without a machine to read.
fn report(services: Vec<ServiceCheck>, parts: Parts) -> MachineReport {
    let mut findings = Vec::new();

    for service in &services {
        for check in &service.ports {
            if let Some(finding) = port_finding(service, check) {
                findings.push(finding);
            }
        }
    }

    let tls = match parts.tls {
        Ok(tls) => {
            findings.extend(tls_finding(&tls));
            Some(tls)
        }
        Err(err) => {
            findings.push(Finding::new(
                Severity::Warning,
                "tls",
                format!("couldn't check whether PHP can verify HTTPS: {err}"),
            ));
            None
        }
    };

    if let Some(health) = &parts.localdb {
        findings.extend(localdb_finding(health));
    }

    let php_path = match parts.php_path {
        Ok(status) => {
            findings.extend(path_findings(&status));
            Some(status)
        }
        Err(err) => {
            findings.push(Finding::new(
                Severity::Warning,
                "path",
                format!("couldn't read whether Rezure's PHP is on PATH: {err}"),
            ));
            None
        }
    };

    if parts.db_profile.is_none() {
        findings.push(Finding::new(
            Severity::Info,
            "database",
            "no database profile is set up yet - the MySQL-family server has no data folder to run against",
        ));
    }

    findings.sort_by_key(|finding| finding.severity as u8);
    MachineReport {
        services,
        tls,
        localdb: parts.localdb,
        php_path,
        db_profile: parts.db_profile,
        findings,
    }
}

/// What a port's holder means for the service that binds it.
fn port_finding(service: &ServiceCheck, check: &PortCheck) -> Option<Finding> {
    let holder = check.holder.as_ref()?;
    let running = service.status == ServiceStatus::Running;
    match (running, holder.kind) {
        // The service itself, or one of its workers.
        (true, HolderKind::Rezure) => None,
        (false, HolderKind::Rezure) => Some(Finding::new(
            Severity::Warning,
            &service.id,
            format!(
                "{} is stopped but {} - Rezure can take the port back",
                service.name, holder.description
            ),
        )),
        (false, _) => Some(Finding::new(
            Severity::Error,
            &service.id,
            format!("{} can't start: {}", service.name, holder.description),
        )),
        (true, _) => Some(Finding::new(
            Severity::Warning,
            &service.id,
            format!(
                "{} is running, but {} as well",
                service.name, holder.description
            ),
        )),
    }
}

fn tls_finding(tls: &TlsCheck) -> Option<Finding> {
    let detail = tls
        .detail
        .as_deref()
        .map(|detail| format!(" ({detail})"))
        .unwrap_or_default();
    match tls.outcome {
        TlsOutcome::Verified => None,
        TlsOutcome::Untrusted => Some(Finding::new(
            Severity::Error,
            "tls",
            format!(
                "PHP can't verify HTTPS certificates{detail} - outbound API calls and Composer \
                 fail with cURL error 60 until the CA bundle is updated"
            ),
        )),
        TlsOutcome::Unreachable => Some(Finding::new(
            Severity::Info,
            "tls",
            format!("couldn't reach the internet to test HTTPS{detail}"),
        )),
        TlsOutcome::Unavailable => Some(Finding::new(
            Severity::Warning,
            "tls",
            format!("couldn't test HTTPS from PHP{detail}"),
        )),
    }
}

fn localdb_finding(health: &LocalDbHealth) -> Option<Finding> {
    let message = match health.verdict {
        SectorVerdict::Supported | SectorVerdict::Unknown => return None,
        SectorVerdict::NeedsFix => {
            "LocalDB can't start on this disk's sector size until Microsoft's registry fix is applied"
        }
        SectorVerdict::RestartPending => {
            "LocalDB's disk fix is applied but Windows hasn't restarted since"
        }
        SectorVerdict::FixIneffective => {
            "LocalDB's disk fix is applied but doesn't reach this disk's driver - SQL Server LocalDB 2019 may still start"
        }
    };
    Some(Finding::new(Severity::Error, "localdb", message))
}

fn path_findings(status: &PhpPathStatus) -> Vec<Finding> {
    let mut findings = Vec::new();
    if status.on_path && !status.in_sync {
        findings.push(Finding::new(
            Severity::Warning,
            "path",
            "Rezure's PHP link on PATH doesn't point at the active PHP version",
        ));
    }
    if status.on_path && !status.conflicts.is_empty() {
        findings.push(Finding::new(
            Severity::Info,
            "path",
            format!(
                "other PHP installs are also on PATH: {}",
                status.conflicts.join(", ")
            ),
        ));
    }
    findings
}

#[cfg(test)]
mod tests {
    use super::*;

    const LARAVEL_CONFIG: &str = "'sqlsrv' => [\n    'driver' => 'sqlsrv',\n    \
        // 'encrypt' => env('DB_ENCRYPT', 'yes'),\n    \
        // 'trust_server_certificate' => env('DB_TRUST_SERVER_CERTIFICATE', 'false'),\n],\n";

    #[test]
    fn a_pgsql_connection_is_read_with_laravels_defaults() {
        assert!(postgres_setup("DB_CONNECTION=mysql\n").is_none());
        // Laravel 11's .env leaves everything but the driver commented out.
        let setup = postgres_setup("DB_CONNECTION=pgsql\n# DB_HOST=127.0.0.1\n").unwrap();
        assert!(setup.uses_local && setup.known_role);
        assert_eq!((setup.port, setup.username.as_str()), (5432, "root"));
    }

    #[test]
    fn a_pgsql_env_written_for_elsewhere_is_told_apart() {
        let setup = postgres_setup(
            "DB_CONNECTION=pgsql\nDB_HOST=db.example.com\nDB_PORT=6543\nDB_USERNAME=forge\n",
        )
        .unwrap();
        assert!(!setup.uses_local && !setup.known_role);
        assert_eq!(setup.port, 6543);
        // An empty DB_PORT falls back to the default, as Laravel's does.
        assert_eq!(
            postgres_setup("DB_CONNECTION=pgsql\nDB_PORT=\n")
                .unwrap()
                .port,
            5432
        );
    }

    #[test]
    fn only_a_sqlsrv_connection_is_read_as_sql_server() {
        assert!(sql_server_setup("DB_CONNECTION=mysql\nDB_HOST=127.0.0.1\n", None).is_none());
        assert!(sql_server_setup("APP_NAME=x\n", None).is_none());
        let setup =
            sql_server_setup("DB_CONNECTION=sqlsrv\nDB_HOST=db.office.local\n", None).unwrap();
        assert_eq!(setup.host, "db.office.local");
        assert!(!setup.uses_localdb && !setup.port_conflicts);
    }

    /// LocalDB has no TCP port, and Laravel appends one whenever DB_PORT
    /// isn't empty — including its own 1433 when the line is missing.
    #[test]
    fn localdb_needs_an_empty_db_port_not_a_missing_one() {
        let base = "DB_CONNECTION=sqlsrv\nDB_HOST='(localdb)\\Rezure'\n";
        let setup = sql_server_setup(&format!("{base}DB_PORT=\n"), None).unwrap();
        assert!(setup.uses_localdb, "{setup:?}");
        assert!(!setup.port_conflicts);
        assert!(sql_server_setup(base, None).unwrap().port_conflicts);
        assert!(
            sql_server_setup(&format!("{base}DB_PORT=1433\n"), None)
                .unwrap()
                .port_conflicts
        );
    }

    /// Laravel ships the config line commented out, so the env var on its
    /// own changes nothing — both have to be there.
    #[test]
    fn trusting_the_certificate_takes_the_config_line_and_the_env_var() {
        let env = "DB_CONNECTION=sqlsrv\nDB_TRUST_SERVER_CERTIFICATE=true\n";
        assert!(
            !sql_server_setup(env, Some(LARAVEL_CONFIG))
                .unwrap()
                .trust_configured
        );
        assert!(!sql_server_setup(env, None).unwrap().trust_configured);

        let enabled = LARAVEL_CONFIG.replace("// 'trust", "'trust");
        assert!(
            sql_server_setup(env, Some(&enabled))
                .unwrap()
                .trust_configured
        );
        assert!(
            !sql_server_setup("DB_CONNECTION=sqlsrv\n", Some(&enabled))
                .unwrap()
                .trust_configured
        );
    }

    #[test]
    fn env_values_are_read_the_way_phpdotenv_reads_them() {
        let env = "# comment\nMAIL_HOST=first\nMAIL_HOST=second\nexport MAIL_PORT=\"1025\"\nMAIL_FROM_NAME='${APP_NAME}'\nMAIL_USERNAME=null # unused\nEMPTY=\n";
        assert_eq!(env_value(env, "MAIL_HOST").as_deref(), Some("first"));
        assert_eq!(env_value(env, "MAIL_PORT").as_deref(), Some("1025"));
        assert_eq!(
            env_value(env, "MAIL_FROM_NAME").as_deref(),
            Some("${APP_NAME}")
        );
        assert_eq!(env_value(env, "MAIL_USERNAME").as_deref(), Some("null"));
        assert_eq!(env_value(env, "EMPTY").as_deref(), Some(""));
        assert_eq!(env_value(env, "MISSING"), None);
        // A key that merely starts with the one asked for isn't it.
        assert_eq!(env_value("MAIL_HOSTNAME=x", "MAIL_HOST"), None);
    }

    #[test]
    fn smtp_to_mailpits_port_on_localhost_matches() {
        let setup = mail_setup("MAIL_MAILER=smtp\nMAIL_HOST=127.0.0.1\nMAIL_PORT=1025\n").unwrap();
        assert!(setup.host_reachable);
        assert!(setup.port_matches);
    }

    /// Laravel's own `.env.example` ships `MAIL_PORT=2525`.
    #[test]
    fn a_local_smtp_on_another_port_is_flagged_not_ignored() {
        let setup = mail_setup("MAIL_MAILER=smtp\nMAIL_HOST=localhost\nMAIL_PORT=2525\n").unwrap();
        assert!(setup.host_reachable);
        assert!(!setup.port_matches);
        assert_eq!(setup.port, Some(2525));
    }

    #[test]
    fn sails_mailpit_hostname_is_recognized_as_unreachable_here() {
        let setup = mail_setup("MAIL_MAILER=smtp\nMAIL_HOST=mailpit\nMAIL_PORT=1025\n").unwrap();
        assert!(!setup.host_reachable);
        assert!(setup.port_matches);
    }

    /// A Laravel 11+ app on Redis queues and cache, Laravel's defaults
    /// everywhere else: Rezure's Redis, `phpredis`.
    #[test]
    fn queues_and_cache_on_redis_are_found_with_laravels_defaults() {
        let setup = redis_setup(
            "QUEUE_CONNECTION=redis\nCACHE_STORE=redis\nSESSION_DRIVER=file\n",
            None,
        )
        .unwrap();
        assert_eq!(setup.used_by, ["QUEUE_CONNECTION", "CACHE_STORE"]);
        assert_eq!(setup.host, "127.0.0.1");
        assert!(setup.host_reachable);
        assert_eq!(setup.port, redis::PORT);
        assert!(setup.port_matches);
        assert_eq!(setup.client, "phpredis");
        assert!(setup.needs_extension());
    }

    /// Horizon only runs against Redis, whatever `.env` says about queues.
    #[test]
    fn horizon_in_composer_json_counts_as_using_redis() {
        let composer = r#"{"require": {"php": "^8.2", "laravel/horizon": "^5.0"}}"#;
        let setup = redis_setup("QUEUE_CONNECTION=database\n", Some(composer)).unwrap();
        assert_eq!(setup.used_by, ["laravel/horizon"]);
        assert!(composer_requires(composer, HORIZON_PACKAGE));
        assert!(!composer_requires("not json", HORIZON_PACKAGE));
    }

    #[test]
    fn sails_redis_hostname_and_predis_are_recognized() {
        let setup = redis_setup(
            "CACHE_DRIVER=redis\nREDIS_HOST=redis\nREDIS_PORT=6380\nREDIS_CLIENT=predis\n",
            None,
        )
        .unwrap();
        assert!(!setup.host_reachable);
        assert!(!setup.port_matches);
        assert!(!setup.needs_extension(), "predis is a Composer package");
    }

    /// Nothing on Redis, or a Redis on another machine: nothing to check.
    #[test]
    fn projects_not_on_local_redis_are_left_alone() {
        // `.env.example` always carries REDIS_HOST; that alone isn't use.
        assert_eq!(
            redis_setup("REDIS_HOST=127.0.0.1\nQUEUE_CONNECTION=database\n", None),
            None
        );
        assert_eq!(
            redis_setup(
                "QUEUE_CONNECTION=redis\nREDIS_HOST=eu1-cache.upstash.io\n",
                None
            ),
            None
        );
    }

    #[test]
    fn the_pre_laravel_7_driver_key_counts_too() {
        assert!(mail_setup("MAIL_DRIVER=smtp\nMAIL_HOST=127.0.0.1\nMAIL_PORT=1025\n").is_some());
    }

    #[test]
    fn deliberate_non_local_mail_setups_are_left_alone() {
        for env in [
            "MAIL_MAILER=log\nMAIL_HOST=127.0.0.1\n",
            "MAIL_MAILER=smtp\nMAIL_HOST=smtp.mailgun.org\nMAIL_PORT=587\n",
            "MAIL_MAILER=ses\n",
            "APP_NAME=Laravel\n",
        ] {
            assert_eq!(mail_setup(env), None, "{env}");
        }
    }

    const LARAVEL_ISH: &str = r#"{
        "require": {
            "php": "^8.2",
            "ext-intl": "*",
            "ext-redis": "*",
            "laravel/framework": "^11.0"
        },
        "require-dev": {
            "ext-xdebug": "*",
            "phpunit/phpunit": "^11.0"
        }
    }"#;

    #[test]
    fn only_ext_requirements_are_read_and_dev_only_ones_are_marked() {
        let found = required_extensions(LARAVEL_ISH);

        assert_eq!(
            found,
            vec![
                ("intl".to_string(), false),
                ("redis".to_string(), false),
                ("xdebug".to_string(), true),
            ],
            "packages and the `php` constraint itself are not extensions"
        );
    }

    /// A file being edited is not a failure worth surfacing.
    #[test]
    fn malformed_composer_json_yields_nothing_rather_than_an_error() {
        assert!(required_extensions("{ not json").is_empty());
        assert!(required_extensions("").is_empty());
    }

    /// An extension named in both sections is a real requirement, not a
    /// dev-only one.
    #[test]
    fn a_requirement_in_both_sections_is_not_dev_only() {
        let both = r#"{"require":{"ext-intl":"*"},"require-dev":{"ext-intl":"*"}}"#;
        assert_eq!(required_extensions(both), vec![("intl".to_string(), false)]);
    }

    /// The spellings that would otherwise report a loaded extension as
    /// missing: `php -m` and `composer.json` don't agree on case, spaces or
    /// separators.
    #[test]
    fn module_names_match_across_the_spellings_the_two_sides_use() {
        let modules =
            parse_modules("[PHP Modules]\nCore\npdo_mysql\nZend OPcache\n\n[Zend Modules]\n");

        assert!(modules.contains(&normalize("pdo_mysql")));
        assert!(modules.contains(&normalize("zend-opcache")));
        assert!(modules.contains(&normalize("Core")));
        // Section headers are not modules.
        assert!(!modules.iter().any(|m| m.contains("phpmodules")));
    }

    /// The list has to open with what's broken, or it doesn't get read.
    #[test]
    fn missing_requirements_sort_ahead_of_satisfied_and_dev_only_ones() {
        let mut checks = vec![
            ExtensionCheck {
                name: "curl".into(),
                loaded: true,
                dev_only: false,
            },
            ExtensionCheck {
                name: "xdebug".into(),
                loaded: false,
                dev_only: true,
            },
            ExtensionCheck {
                name: "redis".into(),
                loaded: false,
                dev_only: false,
            },
        ];
        checks.sort_by_key(|check| (check.loaded, check.dev_only));

        let order: Vec<&str> = checks.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(order, vec!["redis", "xdebug", "curl"]);

        // Only the one the served app actually needs: a dev-only miss is
        // not something a running site is broken by.
        assert_eq!(missing_from(&checks), vec!["redis".to_string()]);
    }

    /// Runs the whole check against the really-installed PHP, on a project
    /// synthesized to need one extension that is on by default and one that
    /// no official Windows build ships. Run with:
    /// `cargo test --lib services::doctor::tests::print_diagnosis -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn print_diagnosis() {
        let dir = std::env::temp_dir().join("rezure-test-doctor-real");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("composer.json"),
            r#"{"require":{"php":"^8.2","ext-intl":"*","ext-redis":"*","ext-mbstring":"*"},
                "require-dev":{"ext-xdebug":"*"}}"#,
        )
        .unwrap();

        let diagnosis = diagnose(&dir).unwrap();
        println!("php {}", diagnosis.php_version);
        for check in &diagnosis.extensions {
            println!(
                "  {} {}{}",
                if check.loaded { "ok  " } else { "MISS" },
                check.name,
                if check.dev_only { " (dev only)" } else { "" }
            );
        }
        println!("missing: {:?}", diagnosis.missing);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_verified_probe_carries_no_detail() {
        assert_eq!(classify_tls("0 "), (TlsOutcome::Verified, None));
    }

    /// The case this check exists for.
    #[test]
    fn error_60_reads_as_an_untrusted_certificate() {
        let (outcome, detail) =
            classify_tls("60 SSL certificate problem: unable to get local issuer certificate");
        assert_eq!(outcome, TlsOutcome::Untrusted);
        assert_eq!(
            detail.as_deref(),
            Some("SSL certificate problem: unable to get local issuer certificate")
        );
        assert_eq!(
            classify_tls("77 error setting certificate file").0,
            TlsOutcome::Untrusted
        );
    }

    /// Offline says nothing about the bundle, so it mustn't read as a fault.
    #[test]
    fn network_failures_are_unreachable_not_untrusted() {
        assert_eq!(
            classify_tls("6 Could not resolve host: repo.packagist.org").0,
            TlsOutcome::Unreachable
        );
        assert_eq!(
            classify_tls("28 Connection timed out").0,
            TlsOutcome::Unreachable
        );
    }

    #[test]
    fn a_php_without_curl_or_with_garbled_output_is_unavailable() {
        assert_eq!(classify_tls("nocurl").0, TlsOutcome::Unavailable);
        assert_eq!(
            classify_tls("PHP Warning: something").0,
            TlsOutcome::Unavailable
        );
    }

    /// Runs the real probe against the installed PHP. Run with:
    /// `cargo test --lib services::doctor::tests::print_tls_check -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn print_tls_check() {
        println!("{:?}", check_active_tls().unwrap());
    }

    /// A project with no `composer.json` is a result, not a failure — most of
    /// `www` is WordPress and static folders.
    #[test]
    fn a_project_without_composer_json_reports_nothing_to_check() {
        let dir = std::env::temp_dir().join(format!("rezure-test-doctor-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Skipped when no PHP is installed: the check is about the active
        // one, and there is nothing to be active.
        if php::active_exe().is_err() {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }

        let diagnosis = diagnose(&dir).unwrap();
        assert!(!diagnosis.has_composer_json);
        assert!(diagnosis.extensions.is_empty());
        assert!(diagnosis.missing.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    // ------------------------------------------------------- the machine

    fn holder(port: u16, kind: HolderKind, description: &str) -> PortHolder {
        PortHolder {
            port,
            pid: 1234,
            name: "nginx.exe".to_string(),
            path: Some(r"D:\laragon\bin\nginx\nginx.exe".to_string()),
            kind,
            service: None,
            description: description.to_string(),
        }
    }

    fn service(id: &str, status: ServiceStatus, ports: Vec<PortCheck>) -> ServiceCheck {
        ServiceCheck {
            id: id.to_string(),
            name: id.to_string(),
            status,
            installed: true,
            ports,
        }
    }

    fn healthy_parts() -> Parts {
        Parts {
            tls: Ok(TlsCheck {
                bundle_installed: true,
                outcome: TlsOutcome::Verified,
                detail: None,
            }),
            localdb: None,
            php_path: Ok(PhpPathStatus {
                link_dir: r"C:\rezure\current\php".to_string(),
                on_path: true,
                target: None,
                in_sync: true,
                conflicts: Vec::new(),
                composer_target: None,
                node_target: None,
            }),
            db_profile: None,
        }
    }

    #[test]
    fn a_stopped_service_whose_port_someone_else_holds_cannot_start() {
        let services = vec![
            service(
                "nginx",
                ServiceStatus::Stopped,
                vec![PortCheck {
                    port: 80,
                    holder: Some(holder(
                        80,
                        HolderKind::Foreign,
                        "port 80 is held by Laragon (nginx.exe, pid 1234)",
                    )),
                }],
            ),
            // Its own worker on its own port: nothing to say.
            service(
                "php",
                ServiceStatus::Running,
                vec![PortCheck {
                    port: 9100,
                    holder: Some(holder(9100, HolderKind::Rezure, "ours")),
                }],
            ),
        ];

        let report = report(services, healthy_parts());

        let errors: Vec<&Finding> = report
            .findings
            .iter()
            .filter(|f| f.severity == Severity::Error)
            .collect();
        assert_eq!(errors.len(), 1, "{:?}", report.findings);
        assert_eq!(errors[0].area, "nginx");
        assert!(errors[0].message.contains("can't start"));
        assert!(errors[0].message.contains("Laragon"));
        assert!(!report.findings.iter().any(|f| f.area == "php"));
    }

    #[test]
    fn a_part_that_cannot_be_read_is_a_finding_not_a_failed_report() {
        let parts = Parts {
            tls: Err(AppError::BinaryNotInstalled("PHP".to_string())),
            php_path: Err(AppError::Io("registry unreadable".to_string())),
            ..healthy_parts()
        };

        let report = report(Vec::new(), parts);

        assert!(report.tls.is_none());
        assert!(report.php_path.is_none());
        let areas: Vec<&str> = report.findings.iter().map(|f| f.area.as_str()).collect();
        assert!(areas.contains(&"tls"), "{areas:?}");
        assert!(areas.contains(&"path"), "{areas:?}");
    }

    #[test]
    fn findings_come_most_serious_first() {
        let mut parts = healthy_parts();
        parts.tls = Ok(TlsCheck {
            bundle_installed: false,
            outcome: TlsOutcome::Untrusted,
            detail: Some("SSL certificate problem".to_string()),
        });
        parts.localdb = Some(LocalDbHealth {
            verdict: SectorVerdict::Supported,
            sector_bytes: Some(4096),
            fix_applied: false,
        });

        let report = report(Vec::new(), parts);

        // No profile (info) and an untrusted certificate (error).
        let severities: Vec<Severity> = report.findings.iter().map(|f| f.severity).collect();
        assert_eq!(severities, [Severity::Error, Severity::Info]);
        assert!(report.findings[0].message.contains("CA bundle"));
    }

    /// The whole check against this machine. Run with
    /// `cargo test --lib services::doctor::tests::print_machine_report -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn print_machine_report() {
        let ctx = Ctx::for_test(crate::services::ServiceManager::new(Vec::new())).0;
        println!("{:#?}", machine(&ctx));
    }
}
