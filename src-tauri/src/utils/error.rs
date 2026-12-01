use serde::Serialize;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum AppError {
    // The "not found" variants carry what *would* have matched, so a caller
    // without a dropdown to pick from (an AI app over MCP, v3.9) is told its
    // options — see `services::resolve`.
    #[error("service not found: {id}{}", choices(available))]
    ServiceNotFound { id: String, available: Vec<String> },

    #[error("php version not installed: {version}{}", choices(available))]
    PhpVersionNotFound {
        version: String,
        available: Vec<String>,
    },

    #[error("node version not installed: {version}{}", choices(available))]
    NodeVersionNotFound {
        version: String,
        available: Vec<String>,
    },

    #[error("Composer version not installed: {version}{}", choices(available))]
    ComposerVersionNotFound {
        version: String,
        available: Vec<String>,
    },

    /// A name that fits more than one thing: `"8.3"` with PHP 8.3.12 and
    /// 8.3.20 both installed.
    #[error("\"{query}\" matches more than one {what}: {} - say which one", matches.join(", "))]
    Ambiguous {
        what: String,
        query: String,
        matches: Vec<String>,
    },

    /// An argument a caller without a form (an AI app over MCP) left out
    /// or got the wrong shape of.
    #[error("{name}: {reason}")]
    InvalidArgument { name: String, reason: String },

    /// A value outside a fixed set of choices (a runtime, a log source).
    #[error("{value} isn't a {what}{}", choices(available))]
    InvalidChoice {
        what: String,
        value: String,
        available: Vec<String>,
    },

    #[error("no {runtime} version {version} in the catalog")]
    CatalogVersionNotFound { runtime: String, version: String },

    #[error("PHP {0} is already installed")]
    PhpVersionAlreadyInstalled(String),

    #[error("unknown binary package: {0}")]
    UnknownBinary(String),

    #[error("{id} isn't available for PHP {php_version} yet")]
    ExtensionUnavailable { id: String, php_version: String },

    #[error("unknown PHP extension: {id}{}", choices(available))]
    UnknownExtension { id: String, available: Vec<String> },

    #[error("download failed: {0}")]
    Download(String),

    #[error("checksum mismatch for {id}: expected {expected}, got {actual}")]
    ChecksumMismatch {
        id: String,
        expected: String,
        actual: String,
    },

    #[error("failed to extract archive: {0}")]
    Extract(String),

    #[error("io error: {0}")]
    Io(String),

    #[error("{0} isn't installed yet - download it from the Binaries panel first")]
    BinaryNotInstalled(String),

    #[error("{0} isn't running - start it first")]
    ServiceNotRunning(String),

    #[error("{0} has no web interface to open")]
    NoWebUi(String),

    #[error("failed to start {name}: {reason}")]
    ProcessSpawnFailed { name: String, reason: String },

    #[error("failed to prepare {name}'s data directory: {reason}")]
    ProcessBootstrapFailed { name: String, reason: String },

    #[error("port {port} is already in use - stop whatever's using it before starting {name}")]
    PortInUse { port: u16, name: String },

    #[error(
        "hosts file update was cancelled - click Yes on the admin prompt to let project domains resolve in your browser"
    )]
    HostsUpdateCancelled,

    #[error("failed to update the hosts file: {0}")]
    HostsUpdateFailed(String),

    #[error("unknown project template: {0}")]
    UnknownTemplate(String),

    #[error(
        "\"{0}\" isn't a valid project name - use lowercase letters, digits, and hyphens only"
    )]
    InvalidProjectName(String),

    #[error("a project named \"{0}\" already exists")]
    ProjectAlreadyExists(String),

    #[error("failed to create the project: {0}")]
    ScaffoldFailed(String),

    #[error("project not found: {id}{}", choices(available))]
    ProjectNotFound { id: String, available: Vec<String> },

    #[error("couldn't delete the project: {0}")]
    ProjectDeleteFailed(String),

    #[error("couldn't open {target}: {reason}")]
    OpenFailed { target: String, reason: String },

    /// The code editor chosen in Settings isn't on this machine.
    /// `installed` lists the ones that are, for the message.
    #[error(
        "{editor} wasn't found on this machine - install it, or choose another editor in Settings{}",
        found_editors(installed)
    )]
    EditorNotFound {
        editor: String,
        installed: Vec<String>,
    },

    #[error(
        "\"{name}\" isn't a valid {kind} name - use letters, digits, underscores and hyphens only"
    )]
    InvalidDatabaseName { name: String, kind: String },

    // No engine name in the prefix: the same path now also talks to remote
    // MySQL servers, and labelling their errors "MariaDB" sent people
    // looking in the wrong place.
    #[error("{0}")]
    DatabaseQueryFailed(String),

    #[error("SSH tunnel failed: {0}")]
    TunnelFailed(String),

    #[error("export of \"{0}\" was cancelled")]
    ExportCancelled(String),

    #[error("couldn't share this project: {0}")]
    ShareFailed(String),

    /// Browsing, downloading or removing a sticker. The reason is written for
    /// the person reading it ("that file isn't the sticker the catalog
    /// listed"), not copied from a transport error.
    #[error("{0}")]
    StickerFailed(String),

    #[error("can't reach {host}:{port} - {reason}")]
    ServerUnreachable {
        host: String,
        port: u16,
        reason: String,
    },

    #[error("no such SQL client: {0}")]
    UnknownDbClient(String),

    #[error("settings error: {0}")]
    Settings(String),

    #[error("database error: {0}")]
    Database(String),

    /// Asked for while `setup()` is still putting Rezure's state in place —
    /// see `services::ctx::Ctx::from_app`.
    #[error("Rezure is still starting up - {0} isn't ready yet, try again in a moment")]
    NotReady(String),

    /// Another action holds a resource this one needs — see
    /// `services::ops_lock`. `since` is how many seconds it has held it.
    #[error("{resource} is busy - {operation} by {by} in progress for {since}s. Try again once it's done")]
    ServiceBusy {
        resource: String,
        operation: String,
        by: String,
        since: u64,
    },

    /// An operation stopped at its `CancelToken` — see `services::progress`.
    /// The text says what was stopped: "installing PHP 8.4.1".
    #[error("{0} was cancelled")]
    Cancelled(String),

    /// A setting the one asking may not change — see
    /// `services::settings::protected_from`.
    #[error("{field} can only be changed from Rezure itself, not by {by}")]
    SettingLocked { field: String, by: String },

    #[error("database profile not found: {id}{}", choices(available))]
    ProfileNotFound { id: String, available: Vec<String> },

    #[error("that profile can't be removed - {0}")]
    ProfileUndeletable(String),

    #[error("{path} is already registered as the \"{name}\" profile")]
    DatadirAlreadyRegistered { path: String, name: String },

    #[error(
        "{path} doesn't look like a {engine} data directory - pick the folder that holds ibdata1"
    )]
    NotADatadir { path: String, engine: String },

    /// A path a caller typed (not picked from a dialog) that should be an
    /// existing folder and isn't.
    #[error("{path} isn't a folder that exists - {expected}")]
    NotAFolder { path: String, expected: String },

    #[error(
        "no {engine} {version} binary is installed - this profile's data needs that version, so install a matching one from the Switch page"
    )]
    EngineBinaryMissing { engine: String, version: String },

    #[error(
        "this datadir was written by {found}, but the profile says {expected} - opening it with the wrong engine can corrupt it"
    )]
    EngineMismatch { found: String, expected: String },

    #[error(
        "{name}'s database server looks like it's still running against this data directory - stop it there first"
    )]
    DatadirInUse { name: String },

    #[error("switched back to \"{restored}\" - {reason}")]
    SwitchRolledBack { restored: String, reason: String },

    #[error("{reason}")]
    PortHolderProtected { port: u16, reason: String },

    #[error(
        "stopping the {0} service was cancelled - click Yes on the admin prompt to let Rezure stop it"
    )]
    WindowsServiceStopCancelled(String),

    #[error("couldn't stop the {name} service: {reason}")]
    WindowsServiceStopFailed { name: String, reason: String },

    #[error("{0} isn't installed on this PC anymore - refresh and try again")]
    ExternalAppNotFound(String),

    #[error(
        "setting up {0} was cancelled - click Yes on the admin prompt to let Rezure change its settings"
    )]
    ExternalAppSetupCancelled(String),

    #[error("couldn't set up {app}: {reason}")]
    ExternalAppSetupFailed { app: String, reason: String },

    #[error("{path} can't be added as a project - {reason}")]
    UnusableProjectPath { path: String, reason: String },

    #[error("{path} is already a project here (\"{name}\")")]
    ProjectAlreadyLinked { path: String, name: String },

    #[error("there's no framework called \"{0}\" - reload the list and pick again")]
    UnknownFramework(String),

    #[error("\"{docroot}\" can't be served - {reason}")]
    InvalidDocroot { docroot: String, reason: String },

    #[error("port {port} can't be used for a dev server - {reason}")]
    InvalidDevPort { port: u16, reason: String },

    #[error("port {port} is already {by}'s dev server port - pick another")]
    DevPortTaken { port: u16, by: String },

    #[error("\"{script}\" can't be used as a dev server script - it {reason}")]
    InvalidDevScript { script: String, reason: String },

    #[error("{name}'s dev server can't start yet - {reason}")]
    DevServerNotReady { name: String, reason: String },

    #[error("{name}'s dev server didn't come up - {reason}")]
    DevServerFailed { name: String, reason: String },

    #[error("stop {name}'s dev server before changing its port or script")]
    DevServerRunning { name: String },

    #[error("{0} isn't served through a dev server - only JavaScript and Node projects are")]
    NotADevServerProject(String),

    #[error("can't start {name} - {holder}")]
    PortInUseBy {
        port: u16,
        name: String,
        holder: String,
    },

    #[error("{path} can't be attached - {reason}")]
    AttachmentRejected { path: String, reason: String },

    #[error("connection not found: {id}{}", choices(available))]
    ConnectionNotFound { id: String, available: Vec<String> },

    #[error("{endpoint} is already saved as the \"{name}\" connection")]
    ConnectionAlreadyExists { endpoint: String, name: String },

    #[error(
        "\"{name}\" is read-only - turn that off in the connection's settings if you really mean to write to it"
    )]
    ConnectionReadOnly { name: String },

    #[error("{0}")]
    InvalidConnection(String),

    #[error("Windows Credential Manager refused the password: {0}")]
    CredentialStore(String),

    #[error("couldn't send the ticket: {0}")]
    TicketSubmitFailed(String),

    #[error("couldn't load your ticket history: {0}")]
    TicketHistoryFailed(String),

    #[error(
        "{0} is installed under Microsoft's license - accept it first to let Rezure install it"
    )]
    LicenseNotAccepted(String),

    #[error(
        "installing {0} was cancelled - click Yes on the admin prompt to let Windows install it"
    )]
    InstallerCancelled(String),

    #[error("{name} didn't install: {reason}")]
    InstallerFailed { name: String, reason: String },

    #[error(
        "the Microsoft ODBC Driver for SQL Server isn't installed - install it from PHP Extensions (or the Databases page) first"
    )]
    OdbcDriverMissing,

    #[error("{0}")]
    UnsupportedOnSqlServer(String),

    #[error("PostgreSQL version not installed: {version}{}", choices(available))]
    PostgresVersionNotFound {
        version: String,
        available: Vec<String>,
    },

    #[error(
        "PostgreSQL refuses to run with administrator rights, and Rezure was started as administrator - close it and open it normally, then start PostgreSQL again"
    )]
    PostgresElevated,

    /// The disk under LocalDB reports a sector size SQL Server can't run on
    /// — see `services::localdb_health`. A variant of its own, not a
    /// `ProcessSpawnFailed`, so telemetry can count how often it happens.
    #[error(
        "SQL Server LocalDB can't start on this disk: Windows reports {sector}, and SQL Server only supports 512 and 4096 - use Fix disk compatibility on the SQL Server card (one admin prompt, then restart Windows)"
    )]
    LocalDbSectorSize { sector: String },

    #[error(
        "SQL Server LocalDB can't start yet: the disk compatibility fix is in place, but Windows reports {sector} until it restarts - restart Windows, then start SQL Server again"
    )]
    LocalDbRestartPending { sector: String },

    #[error(
        "SQL Server LocalDB can't start on this disk: Windows still reports {sector} after a restart with the disk compatibility fix in place, so this disk isn't driven by Windows' own NVMe driver - update the storage driver, or keep SQL Server on a disk with 4096-byte sectors"
    )]
    LocalDbFixIneffective { sector: String },

    /// `SqlLocalDB start` failed, or claimed success and left the instance
    /// stopped — for any reason other than the disk.
    #[error("SQL Server LocalDB didn't start: {reason}")]
    LocalDbStartFailed { reason: String },

    #[error(
        "the disk compatibility fix was cancelled - click Yes on the admin prompt to apply it"
    )]
    LocalDbFixCancelled,

    #[error("couldn't apply the disk compatibility fix: {0}")]
    LocalDbFixFailed(String),
}

/// How many choices a message lists before summing up the rest.
const CHOICES_SHOWN: usize = 12;

/// The valid choices, appended to a "not found" message: ` - choose one of:
/// 8.4.1, 8.3.20`. Empty when there are none to offer (nothing installed,
/// or a caller that couldn't tell), which leaves the message as it was.
fn choices(available: &[String]) -> String {
    if available.is_empty() {
        return String::new();
    }
    let shown: Vec<&str> = available
        .iter()
        .take(CHOICES_SHOWN)
        .map(String::as_str)
        .collect();
    let rest = available.len().saturating_sub(CHOICES_SHOWN);
    if rest == 0 {
        format!(" - choose one of: {}", shown.join(", "))
    } else {
        format!(" - choose one of: {} and {rest} more", shown.join(", "))
    }
}

/// The editors that are installed, appended to [`AppError::EditorNotFound`]:
/// ` (found: Cursor, Zed)`. Empty when there are none.
fn found_editors(installed: &[String]) -> String {
    if installed.is_empty() {
        String::new()
    } else {
        format!(" (found: {})", installed.join(", "))
    }
}

/// Serialized as its `Display` message (the `#[error("...")]` text) rather
/// than its structural data, so a rejected `invoke()` on the frontend gets
/// a message it can show directly instead of `{ "PortInUse": { ... } }`.
impl Serialize for AppError {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(&self.to_string())
    }
}

impl AppError {
    /// The kind of failure, as a stable identifier (the variant's name) —
    /// what telemetry's `error.report` events carry. Never the message:
    /// messages hold paths, project names and hostnames from the user's
    /// machine, and the dashboard groups errors by this exact string, so it
    /// mustn't vary with them either.
    pub fn code(&self) -> &'static str {
        match self {
            Self::ServiceNotFound { .. } => "ServiceNotFound",
            Self::PhpVersionNotFound { .. } => "PhpVersionNotFound",
            Self::NodeVersionNotFound { .. } => "NodeVersionNotFound",
            Self::ComposerVersionNotFound { .. } => "ComposerVersionNotFound",
            Self::Ambiguous { .. } => "Ambiguous",
            Self::InvalidChoice { .. } => "InvalidChoice",
            Self::InvalidArgument { .. } => "InvalidArgument",
            Self::CatalogVersionNotFound { .. } => "CatalogVersionNotFound",
            Self::PhpVersionAlreadyInstalled { .. } => "PhpVersionAlreadyInstalled",
            Self::UnknownBinary { .. } => "UnknownBinary",
            Self::ExtensionUnavailable { .. } => "ExtensionUnavailable",
            Self::UnknownExtension { .. } => "UnknownExtension",
            Self::Download { .. } => "Download",
            Self::ChecksumMismatch { .. } => "ChecksumMismatch",
            Self::Extract { .. } => "Extract",
            Self::Io { .. } => "Io",
            Self::BinaryNotInstalled { .. } => "BinaryNotInstalled",
            Self::ServiceNotRunning { .. } => "ServiceNotRunning",
            Self::NoWebUi { .. } => "NoWebUi",
            Self::ProcessSpawnFailed { .. } => "ProcessSpawnFailed",
            Self::ProcessBootstrapFailed { .. } => "ProcessBootstrapFailed",
            Self::PortInUse { .. } => "PortInUse",
            Self::HostsUpdateCancelled => "HostsUpdateCancelled",
            Self::HostsUpdateFailed { .. } => "HostsUpdateFailed",
            Self::UnknownTemplate { .. } => "UnknownTemplate",
            Self::InvalidProjectName { .. } => "InvalidProjectName",
            Self::ProjectAlreadyExists { .. } => "ProjectAlreadyExists",
            Self::ScaffoldFailed { .. } => "ScaffoldFailed",
            Self::ProjectNotFound { .. } => "ProjectNotFound",
            Self::ProjectDeleteFailed { .. } => "ProjectDeleteFailed",
            Self::OpenFailed { .. } => "OpenFailed",
            Self::EditorNotFound { .. } => "EditorNotFound",
            Self::InvalidDatabaseName { .. } => "InvalidDatabaseName",
            Self::DatabaseQueryFailed { .. } => "DatabaseQueryFailed",
            Self::TunnelFailed { .. } => "TunnelFailed",
            Self::ExportCancelled { .. } => "ExportCancelled",
            Self::ShareFailed { .. } => "ShareFailed",
            Self::StickerFailed { .. } => "StickerFailed",
            Self::ServerUnreachable { .. } => "ServerUnreachable",
            Self::UnknownDbClient { .. } => "UnknownDbClient",
            Self::Settings { .. } => "Settings",
            Self::Database { .. } => "Database",
            Self::NotReady { .. } => "NotReady",
            Self::ServiceBusy { .. } => "ServiceBusy",
            Self::Cancelled { .. } => "Cancelled",
            Self::SettingLocked { .. } => "SettingLocked",
            Self::ProfileNotFound { .. } => "ProfileNotFound",
            Self::ProfileUndeletable { .. } => "ProfileUndeletable",
            Self::DatadirAlreadyRegistered { .. } => "DatadirAlreadyRegistered",
            Self::NotADatadir { .. } => "NotADatadir",
            Self::NotAFolder { .. } => "NotAFolder",
            Self::EngineBinaryMissing { .. } => "EngineBinaryMissing",
            Self::EngineMismatch { .. } => "EngineMismatch",
            Self::DatadirInUse { .. } => "DatadirInUse",
            Self::SwitchRolledBack { .. } => "SwitchRolledBack",
            Self::PortHolderProtected { .. } => "PortHolderProtected",
            Self::WindowsServiceStopCancelled { .. } => "WindowsServiceStopCancelled",
            Self::WindowsServiceStopFailed { .. } => "WindowsServiceStopFailed",
            Self::ExternalAppNotFound { .. } => "ExternalAppNotFound",
            Self::ExternalAppSetupCancelled { .. } => "ExternalAppSetupCancelled",
            Self::ExternalAppSetupFailed { .. } => "ExternalAppSetupFailed",
            Self::UnusableProjectPath { .. } => "UnusableProjectPath",
            Self::ProjectAlreadyLinked { .. } => "ProjectAlreadyLinked",
            Self::UnknownFramework { .. } => "UnknownFramework",
            Self::InvalidDocroot { .. } => "InvalidDocroot",
            Self::InvalidDevPort { .. } => "InvalidDevPort",
            Self::DevPortTaken { .. } => "DevPortTaken",
            Self::InvalidDevScript { .. } => "InvalidDevScript",
            Self::DevServerNotReady { .. } => "DevServerNotReady",
            Self::DevServerFailed { .. } => "DevServerFailed",
            Self::DevServerRunning { .. } => "DevServerRunning",
            Self::NotADevServerProject { .. } => "NotADevServerProject",
            Self::PortInUseBy { .. } => "PortInUseBy",
            Self::AttachmentRejected { .. } => "AttachmentRejected",
            Self::ConnectionNotFound { .. } => "ConnectionNotFound",
            Self::ConnectionAlreadyExists { .. } => "ConnectionAlreadyExists",
            Self::ConnectionReadOnly { .. } => "ConnectionReadOnly",
            Self::InvalidConnection { .. } => "InvalidConnection",
            Self::CredentialStore { .. } => "CredentialStore",
            Self::TicketSubmitFailed { .. } => "TicketSubmitFailed",
            Self::TicketHistoryFailed { .. } => "TicketHistoryFailed",
            Self::LicenseNotAccepted { .. } => "LicenseNotAccepted",
            Self::InstallerCancelled { .. } => "InstallerCancelled",
            Self::InstallerFailed { .. } => "InstallerFailed",
            Self::OdbcDriverMissing => "OdbcDriverMissing",
            Self::UnsupportedOnSqlServer { .. } => "UnsupportedOnSqlServer",
            Self::PostgresVersionNotFound { .. } => "PostgresVersionNotFound",
            Self::PostgresElevated => "PostgresElevated",
            Self::LocalDbSectorSize { .. } => "LocalDbSectorSize",
            Self::LocalDbRestartPending { .. } => "LocalDbRestartPending",
            Self::LocalDbFixIneffective { .. } => "LocalDbFixIneffective",
            Self::LocalDbStartFailed { .. } => "LocalDbStartFailed",
            Self::LocalDbFixCancelled => "LocalDbFixCancelled",
            Self::LocalDbFixFailed { .. } => "LocalDbFixFailed",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_is_the_variant_name_and_never_the_message() {
        let err = AppError::PortInUse {
            port: 80,
            name: r"C:\Users\someone\secret-project".to_string(),
        };
        assert_eq!(err.code(), "PortInUse");
        assert_eq!(AppError::Io(r"C:\Users\someone".to_string()).code(), "Io");
        assert_eq!(
            AppError::HostsUpdateCancelled.code(),
            "HostsUpdateCancelled"
        );
    }
}
