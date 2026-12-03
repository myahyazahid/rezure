//! Who is holding a port, and whether Rezure may take it back.
//!
//! "Port already in use" is the most common reason a service won't start,
//! and on its own it's a dead end — the user is told to stop something
//! without being told *what*. This module answers that, and classifies the
//! answer, because the right action differs sharply:
//!
//! - Rezure's own leftover process is safe to kill; it's usually an orphan
//!   from a previous run that outlived the app (see
//!   `process::ProcessService::reap_orphan` for the case that's meant to
//!   catch, and can't always).
//! - Another developer tool is the user's call, with a real name attached.
//! - A Windows service (Odoo's PostgreSQL, a MySQL from Oracle's installer)
//!   is stopped as a service, through a UAC prompt — see `windows_services`.
//! - A system process must never be killed, and saying so is more useful
//!   than failing to.

use std::path::PathBuf;
use std::process::Command;

use serde::Serialize;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

use super::activity::{Actor, Change, Domain};
use super::binaries;
use super::ctx::Ctx;
use super::windows_services::{self, WindowsService};
use crate::utils::command::HiddenWindow;
use crate::utils::error::AppError;

/// What kind of thing is holding the port, which decides what Rezure offers
/// to do about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum HolderKind {
    /// A process running one of Rezure's own binaries — almost always an
    /// orphan of a previous run. Safe to reclaim.
    Rezure,
    /// Someone else's process. Killable, but only the user can say whether
    /// it should be.
    Foreign,
    /// A process run by a Windows service — `PortHolder::service` names it.
    /// Usually under another account, so it can't be killed from here; it's
    /// stopped as a service instead, with the user's approval on a UAC
    /// prompt.
    Service,
    /// The kernel, a driver, or a process with no readable path — `System`
    /// (pid 4) holds port 80 whenever IIS or the Windows HTTP service is
    /// enabled. Killing it is impossible and asking would be misleading.
    System,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PortHolder {
    pub port: u16,
    pub pid: u32,
    /// Process name, e.g. `nginx.exe` — what the user would recognize.
    pub name: String,
    /// Full path when readable, so a foreign process can be identified as
    /// Laragon's or XAMPP's rather than just "nginx".
    pub path: Option<String>,
    pub kind: HolderKind,
    /// The Windows service behind it, set exactly when `kind` is `Service`.
    pub service: Option<WindowsService>,
    /// A sentence naming the holder, ready to show.
    pub description: String,
}

impl PortHolder {
    /// Whether Rezure will offer to stop it — by killing it, or for a
    /// Windows service by stopping the service. False for system processes,
    /// which can't be stopped either way and shouldn't be suggested.
    pub fn reclaimable(&self) -> bool {
        self.kind != HolderKind::System
    }
}

/// Every listening TCP socket, IPv4 and IPv6, as `(port, pid)`, via
/// `netstat -ano`. A port bound on both stacks appears twice.
///
/// No `-p TCP`: that lists IPv4 only, and Node 17+ resolves `localhost` to
/// `::1` first — so Vite, Astro and friends often listen on IPv6 alone and
/// would look like they hold no port at all.
///
/// `netstat` rather than a Windows API call: it needs no new dependency,
/// and it's the same "shell out to a tool that ships with Windows" approach
/// `process::kill_process_tree` already takes with `taskkill`.
pub(crate) fn listening_sockets() -> Vec<(u16, u32)> {
    let Ok(output) = Command::new("netstat").args(["-ano"]).hidden().output() else {
        return Vec::new();
    };
    parse_listening(&String::from_utf8_lossy(&output.stdout))
}

fn parse_listening(text: &str) -> Vec<(u16, u32)> {
    let mut sockets = Vec::new();
    for line in text.lines() {
        // Every field is optional per line, and a missing one means "not a
        // connection row" — `netstat` opens with a blank line and a header.
        // These must `continue`, never `?`: returning on the first short
        // line would abandon the scan before reaching any data at all.
        // UDP rows have no state column, so they never match the pattern.
        let fields: Vec<&str> = line.split_whitespace().collect();
        let [proto, local, _foreign, state, pid] = fields[..] else {
            continue;
        };
        if !proto.eq_ignore_ascii_case("TCP") || !state.eq_ignore_ascii_case("LISTENING") {
            continue;
        }
        // `local` is `0.0.0.0:80`, `127.0.0.1:80` or `[::]:80` — the port is
        // whatever follows the last colon, so an IPv6 address doesn't
        // confuse the split.
        let Some((_, bound_port)) = local.rsplit_once(':') else {
            continue;
        };
        if let (Ok(port), Ok(pid)) = (bound_port.parse::<u16>(), pid.parse::<u32>()) {
            sockets.push((port, pid));
        }
    }
    sockets
}

/// The PID listening on `port`, among `sockets`.
fn listening_pid(port: u16, sockets: &[(u16, u32)]) -> Option<u32> {
    sockets
        .iter()
        .find(|(bound, _)| *bound == port)
        .map(|(_, pid)| *pid)
}

/// The ports `root` and every process it started are listening on, sorted.
///
/// What tells a dev server that came up on the wrong port apart from one
/// that's still starting: `npm` runs the real server as a grandchild, so
/// `root` itself never listens on anything.
pub fn ports_held_by_tree(root: u32) -> Vec<u16> {
    let mut sys = System::new();
    sys.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());

    let mut tree = std::collections::HashSet::from([root]);
    // Bounded: a recycled pid could in principle close a loop.
    for _ in 0..16 {
        let before = tree.len();
        for (pid, process) in sys.processes() {
            if process
                .parent()
                .is_some_and(|parent| tree.contains(&parent.as_u32()))
            {
                tree.insert(pid.as_u32());
            }
        }
        if tree.len() == before {
            break;
        }
    }

    let mut ports: Vec<u16> = listening_sockets()
        .into_iter()
        .filter(|(_, pid)| tree.contains(pid))
        .map(|(port, _)| port)
        .collect();
    ports.sort_unstable();
    ports.dedup();
    ports
}

/// Identifies whoever is listening on `port`, or `None` if it's free.
pub fn holder(port: u16) -> Option<PortHolder> {
    holder_among(port, &listening_sockets())
}

/// [`holder`] for each of `ports`, from one read of the listening sockets
/// rather than one per port.
pub fn holders(ports: &[u16]) -> Vec<(u16, Option<PortHolder>)> {
    let sockets = listening_sockets();
    ports
        .iter()
        .map(|&port| (port, holder_among(port, &sockets)))
        .collect()
}

/// [`holder`], against sockets already read.
fn holder_among(port: u16, sockets: &[(u16, u32)]) -> Option<PortHolder> {
    let pid = listening_pid(port, sockets)?;

    // pid 0 (Idle) and 4 (System) are the kernel. `System` is what owns a
    // port handed to `http.sys`, i.e. IIS or the Windows HTTP service.
    if pid <= 4 {
        return Some(PortHolder {
            port,
            pid,
            name: "System".to_string(),
            path: None,
            kind: HolderKind::System,
            service: None,
            description: format!(
                "port {port} is reserved by Windows itself - usually IIS or the World Wide Web \
                 Publishing service. Stop that service to free it."
            ),
        });
    }

    let mut sys = System::new();
    let sys_pid = Pid::from_u32(pid);
    sys.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[sys_pid]),
        true,
        ProcessRefreshKind::nothing().with_exe(UpdateKind::Always),
    );

    let process = sys.process(sys_pid);
    let name = process
        .map(|p| p.name().to_string_lossy().to_string())
        .unwrap_or_else(|| "unknown".to_string());
    let path = process
        .and_then(|p| p.exe())
        .map(|exe| exe.display().to_string());
    let ours = path.as_deref().is_some_and(is_rezure_binary);

    // Asked before falling back to "protected": a service's process usually
    // runs under another account, so its path is unreadable too, but unlike
    // the kernel it can be stopped. Rezure never installs services, so its
    // own orphans skip the lookup.
    let service = if ours {
        None
    } else {
        let parent = process.and_then(|p| p.parent()).map(|p| p.as_u32());
        windows_services::owning(pid, parent)
    };

    let kind = match (&path, &service) {
        _ if ours => HolderKind::Rezure,
        (_, Some(_)) => HolderKind::Service,
        // No readable path means a protected process — not something to
        // offer to kill.
        (None, None) => HolderKind::System,
        (Some(_), None) => HolderKind::Foreign,
    };

    let description = match kind {
        HolderKind::Rezure => format!(
            "port {port} is held by a leftover Rezure process ({name}, pid {pid}) from an earlier \
             run"
        ),
        HolderKind::Foreign => match label_for(path.as_deref()) {
            Some(tool) => format!("port {port} is held by {tool} ({name}, pid {pid})"),
            None => format!("port {port} is held by {name} (pid {pid})"),
        },
        HolderKind::Service => match &service {
            Some(service) => format!(
                "port {port} is held by the Windows service \"{}\" ({name}, pid {pid})",
                service.display_name
            ),
            None => format!("port {port} is held by a Windows service ({name}, pid {pid})"),
        },
        HolderKind::System => {
            format!("port {port} is held by a protected system process (pid {pid})")
        }
    };

    Some(PortHolder {
        port,
        pid,
        name,
        path,
        kind,
        service,
        description,
    })
}

/// Whether `path` is one of Rezure's own downloaded binaries — the test for
/// "this is our orphan, not somebody's running server".
fn is_rezure_binary(path: &str) -> bool {
    let path = path.to_lowercase();
    [binaries::install_root(), binaries::user_bin_root()]
        .into_iter()
        .flatten()
        .any(|root| path.starts_with(&root.display().to_string().to_lowercase()))
}

/// Names the tool a foreign process belongs to, so the user recognizes it
/// as *theirs* rather than as an anonymous `httpd.exe`.
fn label_for(path: Option<&str>) -> Option<&'static str> {
    let path = path?.to_lowercase();
    const TOOLS: &[(&str, &str)] = &[
        (r"\laragon", "Laragon"),
        (r"\xampp", "XAMPP"),
        (r"\wamp", "WAMP"),
        (r"\mamp", "MAMP"),
        (r"\docker", "Docker"),
    ];
    TOOLS
        .iter()
        .find(|(marker, _)| path.contains(marker))
        .map(|(_, label)| *label)
}

/// The Services page's "take the port back": [`reclaim`]s `port`, then
/// reports who (if anyone) still holds it. Recorded with whatever held it,
/// since stopping someone else's process is worth knowing about later.
pub fn free(
    ctx: &Ctx,
    port: u16,
    disable_autostart: bool,
    actor: Actor,
) -> Result<Option<PortHolder>, AppError> {
    let before = holder(port);
    let result = reclaim(port, disable_autostart);
    let mut change = Change::new(actor, Domain::Services, "free_port", port.to_string());
    if let Some(before) = &before {
        change = change.detail(before.description.clone());
    }
    if let Err(err) = &result {
        change = change.failed(err.to_string());
    }
    ctx.record_activity(change);
    result?;
    Ok(holder(port))
}

/// Stops whatever is listening on `port`: kills a process, or stops a
/// Windows service through a UAC prompt — with `disable_autostart`, also
/// setting it to start Manually so it doesn't take the port back at the next
/// boot.
///
/// Refuses a system process outright rather than failing obscurely, and
/// re-reads the holder instead of trusting a pid (or a service name) the
/// caller passed in — the process may have exited on its own between being
/// shown and being killed, and a recycled pid would mean killing something
/// unrelated.
///
/// A port can have more than one holder — one process on `127.0.0.1` and
/// another on `::1` — so this goes round again for the next one, a few
/// times at most.
pub fn reclaim(port: u16, disable_autostart: bool) -> Result<(), AppError> {
    let mut stopped: Vec<u32> = Vec::new();
    for _ in 0..3 {
        let Some(holder) = holder(port) else {
            // Free — the thing the caller wanted is true.
            return Ok(());
        };
        if stopped.contains(&holder.pid) {
            // Killed once already and still there: waiting longer won't help.
            return Err(AppError::PortHolderProtected {
                port,
                reason: format!("{} did not release port {port}", holder.name),
            });
        }
        if !holder.reclaimable() {
            return Err(AppError::PortHolderProtected {
                port,
                reason: holder.description,
            });
        }

        match &holder.service {
            Some(service) => windows_services::stop(service, disable_autostart)?,
            None => super::process::kill_process_tree(tree_root(holder.pid)),
        }
        stopped.push(holder.pid);
        wait_released(port, holder.pid);
    }

    match holder(port) {
        None => Ok(()),
        Some(holder) => Err(AppError::PortHolderProtected {
            port,
            reason: format!("{} did not release port {port}", holder.name),
        }),
    }
}

/// Waits up to 2.5 s for `pid` to let go of `port`. Confirms rather than
/// assumes: `taskkill` reporting success doesn't mean the socket is released
/// yet, and a still-held port would otherwise show up as a confusing second
/// failure on the retry.
fn wait_released(port: u16, pid: u32) {
    for _ in 0..25 {
        let still_held = listening_sockets()
            .into_iter()
            .any(|(bound, held_by)| bound == port && held_by == pid);
        if !still_held {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// What [`free_owned`] did about a port.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FreeOutcome {
    pub port: u16,
    /// Rezure's own leftover process it stopped, if there was one.
    pub stopped: Option<PortHolder>,
    /// Whoever holds the port now. Anything that isn't Rezure's own is left
    /// running.
    pub holder: Option<PortHolder>,
    /// What happened, and what's left for the user to do, in words.
    pub message: String,
}

/// Frees `port` for `actor` only from Rezure's own processes: a holder of
/// kind [`HolderKind::Rezure`] (a binary under Rezure's folders, usually an
/// orphan of an earlier run) is stopped; anyone else's (`Foreign`,
/// `Service`, `System`) is never touched, only reported with how to stop it.
///
/// The limited counterpart of [`free`], for a caller that must not decide to
/// stop the user's other programs (an AI app over MCP). Recorded like it.
pub fn free_owned(ctx: &Ctx, port: u16, actor: Actor) -> Result<FreeOutcome, AppError> {
    let before = holder(port);
    let result = reclaim_owned(port, before.clone());
    let mut change = Change::new(actor, Domain::Services, "free_port", port.to_string());
    if let Some(before) = &before {
        change = change.detail(before.description.clone());
    }
    if let Err(err) = &result {
        change = change.failed(err.to_string());
    }
    ctx.record_activity(change);
    let stopped = result?;
    let after = holder(port);
    Ok(FreeOutcome {
        port,
        message: describe_freed(port, stopped.as_ref(), after.as_ref()),
        stopped,
        holder: after,
    })
}

/// Stops Rezure's own holders of `port`, starting from `first` (already
/// read), and stops at the first that isn't Rezure's. Returns the first one
/// it stopped.
fn reclaim_owned(port: u16, first: Option<PortHolder>) -> Result<Option<PortHolder>, AppError> {
    let mut stopped: Option<PortHolder> = None;
    let mut killed: Vec<u32> = Vec::new();
    let mut current = first;
    // A few rounds at most: a port can have a holder per stack.
    for _ in 0..3 {
        let Some(holder) = current else {
            break;
        };
        if holder.kind != HolderKind::Rezure {
            break;
        }
        if killed.contains(&holder.pid) {
            return Err(AppError::PortHolderProtected {
                port,
                reason: format!("{} did not release port {port}", holder.name),
            });
        }
        super::process::kill_process_tree(tree_root(holder.pid));
        killed.push(holder.pid);
        wait_released(port, holder.pid);
        stopped.get_or_insert(holder);
        current = self::holder(port);
    }
    Ok(stopped)
}

/// The sentence [`free_owned`] answers with.
/// How the user gets `holder` off its port, for anything that isn't
/// Rezure's own (which Rezure frees itself): the Windows service to stop,
/// IIS for Windows itself, or the program to close. `None` for Rezure's.
pub fn advice_for(holder: &PortHolder) -> Option<String> {
    Some(match (holder.kind, &holder.service) {
        (HolderKind::Rezure, _) => return None,
        (HolderKind::Service, Some(service)) => format!(
            "Rezure doesn't stop other programs: stop the Windows service \"{}\" ({}) yourself, \
             or use another port",
            service.display_name, service.name
        ),
        (HolderKind::System, _) => "Windows itself holds it: stop IIS or the World Wide Web \
                                    Publishing service yourself, or use another port"
            .to_string(),
        // WSL 2 forwards a Linux server's port to Windows through this
        // relay: closing it does nothing, the server is inside the distro.
        // Redis (6379) is the usual one, installed there before Rezure ran it.
        _ if holder.name.eq_ignore_ascii_case("wslrelay.exe") => {
            "WSL forwards it from a server running in Linux: stop that server inside the \
             distro (for Redis, `sudo service redis-server stop`), or use another port"
                .to_string()
        }
        _ => {
            "Rezure doesn't stop other programs: close it yourself, or use another port".to_string()
        }
    })
}

fn describe_freed(port: u16, stopped: Option<&PortHolder>, now: Option<&PortHolder>) -> String {
    let stopped_part = stopped.map(|holder| {
        format!(
            "stopped a leftover Rezure process ({}, pid {})",
            holder.name, holder.pid
        )
    });
    let Some(now) = now else {
        return match stopped_part {
            Some(stopped) => format!("{stopped} - port {port} is free now"),
            None => format!("port {port} is free"),
        };
    };
    let advice = advice_for(now)
        .unwrap_or_else(|| "it's Rezure's own and can be freed with free_port".to_string());
    match stopped_part {
        Some(stopped) => format!("{stopped}, but {} - {advice}", now.description),
        None => format!("{} - {advice}", now.description),
    }
}

/// The process to kill so that `pid` stays gone: the topmost ancestor still
/// running the same binary as `pid`.
///
/// The process holding a port isn't always the one that matters. nginx's
/// worker holds port 80, but its master respawns a killed worker at once, so
/// killing the holder alone freed nothing and the port came back under a
/// new pid on every retry. MySQL 8 on Windows is the same shape: a monitor
/// `mysqld` whose child `mysqld` does the listening. Climbing only while the
/// binary matches stops at whatever launched the server (Rezure, a shell,
/// Laragon), and it also skips a recycled parent pid that now belongs to
/// something unrelated.
///
/// One exception to "the binary must match": a `cmd.exe` between two
/// processes of the same binary is npm/npx's script shim (`node → cmd /d /s
/// /c → node`), not the user's terminal, so the climb goes through it.
fn tree_root(pid: u32) -> u32 {
    let mut sys = System::new();
    sys.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().with_exe(UpdateKind::Always),
    );

    let mut current = Pid::from_u32(pid);
    // Bounded: two recycled pids could in principle name each other as
    // parent, and this must not spin on that.
    for _ in 0..8 {
        let Some(process) = sys.process(current) else {
            break;
        };
        let Some(parent) = process.parent().and_then(|ppid| sys.process(ppid)) else {
            break;
        };
        let Some(exe) = process.exe() else { break };
        if parent.exe() == Some(exe) {
            current = parent.pid();
            continue;
        }
        let parent_is_shell = parent
            .exe()
            .and_then(|path| path.file_name())
            .is_some_and(|name| name.eq_ignore_ascii_case("cmd.exe"));
        let above_shim = parent
            .parent()
            .and_then(|ppid| sys.process(ppid))
            .filter(|grandparent| parent_is_shell && grandparent.exe() == Some(exe));
        match above_shim {
            Some(grandparent) => current = grandparent.pid(),
            None => break,
        }
    }
    current.as_u32()
}

/// The path a `PortHolder` reports, as a `PathBuf`, for callers comparing
/// against a resolved binary.
#[allow(dead_code)]
pub fn holder_path(holder: &PortHolder) -> Option<PathBuf> {
    holder.path.as_ref().map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    /// Freeing a port nobody holds changes nothing and is still recorded,
    /// without a holder. (A held port means killing a real process, which
    /// stays a manual check.)
    #[test]
    fn freeing_a_free_port_is_recorded_without_a_holder() {
        use crate::services::activity::Outcome;
        use crate::services::ServiceManager;

        let port = {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap().port()
        };
        let (ctx, _) = Ctx::for_test(ServiceManager::new(Vec::new()));

        let left = free(&ctx, port, false, Actor::Ui).unwrap();

        assert!(left.is_none());
        let entries = ctx.activity.after(0);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].action, "free_port");
        assert_eq!(entries[0].target, port.to_string());
        assert_eq!(entries[0].detail, None);
        assert!(matches!(entries[0].outcome, Outcome::Done));
    }

    /// `free_owned` never stops a process that isn't Rezure's: this test
    /// process, listening on a port, is someone else's as far as Rezure is
    /// concerned, and is left running with how to stop it.
    #[test]
    fn freeing_an_owned_port_leaves_a_foreign_holder_alone() {
        use crate::services::ServiceManager;

        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        // Checked first, so this can never get as far as stopping itself.
        let found = holder(port).expect("a bound port must report a holder");
        assert_eq!(found.kind, HolderKind::Foreign, "{found:?}");
        let (ctx, _) = Ctx::for_test(ServiceManager::new(Vec::new()));

        let outcome = free_owned(&ctx, port, Actor::Ui).unwrap();

        assert!(outcome.stopped.is_none());
        let now = outcome.holder.expect("still held");
        assert_eq!(now.pid, std::process::id());
        assert!(
            outcome.message.contains("doesn't stop other programs"),
            "{}",
            outcome.message
        );
        // Still ours to use.
        assert!(listener.local_addr().is_ok());
        assert_eq!(ctx.activity.after(0)[0].action, "free_port");
    }

    #[test]
    fn a_service_holder_is_named_with_how_to_stop_it() {
        let held = PortHolder {
            port: 80,
            pid: 4120,
            name: "inetinfo.exe".to_string(),
            path: None,
            kind: HolderKind::Service,
            service: Some(WindowsService {
                name: "W3SVC".to_string(),
                display_name: "World Wide Web Publishing Service".to_string(),
                starts_with_windows: true,
            }),
            description: "port 80 is held by the Windows service \"World Wide Web Publishing \
                          Service\" (inetinfo.exe, pid 4120)"
                .to_string(),
        };

        let message = describe_freed(80, None, Some(&held));

        assert!(message.contains("(W3SVC) yourself"), "{message}");
        assert_eq!(describe_freed(80, None, None), "port 80 is free");
    }

    /// What `port_holder` tells an AI app: how to stop anything that isn't
    /// Rezure's own, and nothing for Rezure's (it frees those itself).
    #[test]
    fn advice_says_how_to_stop_whatever_isnt_rezures() {
        let holder = |kind, service| PortHolder {
            port: 80,
            pid: 4,
            name: "System".to_string(),
            path: None,
            kind,
            service,
            description: "port 80 is held".to_string(),
        };

        let system = advice_for(&holder(HolderKind::System, None)).unwrap();
        assert!(system.contains("IIS"), "{system}");
        let service = advice_for(&holder(
            HolderKind::Service,
            Some(WindowsService {
                name: "W3SVC".to_string(),
                display_name: "World Wide Web Publishing Service".to_string(),
                starts_with_windows: true,
            }),
        ))
        .unwrap();
        assert!(
            service.contains("\"World Wide Web Publishing Service\" (W3SVC)"),
            "{service}"
        );
        let foreign = advice_for(&holder(HolderKind::Foreign, None)).unwrap();
        assert!(foreign.contains("close it yourself"), "{foreign}");
        let wsl = advice_for(&PortHolder {
            name: "wslrelay.exe".to_string(),
            ..holder(HolderKind::Foreign, None)
        })
        .unwrap();
        assert!(wsl.contains("inside the distro"), "{wsl}");
        assert_eq!(advice_for(&holder(HolderKind::Rezure, None)), None);
    }

    #[test]
    fn netstat_rows_are_parsed_and_everything_else_skipped() {
        let text = "
Active Connections

  Proto  Local Address          Foreign Address        State           PID
  TCP    0.0.0.0:80             0.0.0.0:0              LISTENING       4120
  TCP    [::1]:5173             [::]:0                 LISTENING       912
  TCP    127.0.0.1:51000        127.0.0.1:80           ESTABLISHED     77
  UDP    0.0.0.0:5353           *:*                                    1500
  UDP    [::]:5353              *:*                                    1500
";
        assert_eq!(parse_listening(text), vec![(80, 4120), (5173, 912)]);
    }

    /// The tree includes the root itself: this test process listening on a
    /// port of its own is found from its own pid.
    #[test]
    fn a_tree_reports_the_ports_its_processes_listen_on() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let held = ports_held_by_tree(std::process::id());
        drop(listener);
        assert!(held.contains(&port), "{held:?} should contain {port}");
    }

    #[test]
    fn a_free_port_has_no_holder() {
        // Bind and drop to find a port nothing wants.
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);

        assert!(holder(port).is_none());
    }

    /// The port this test process itself is listening on has to come back
    /// with this process's own pid — that's the whole lookup working.
    #[test]
    fn a_bound_port_reports_the_process_holding_it() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();

        let found = holder(port);
        drop(listener);

        let found = found.expect("a bound port must report a holder");
        assert_eq!(found.pid, std::process::id());
        assert_eq!(found.port, port);
        assert!(
            found.description.contains(&port.to_string()),
            "the description should name the port, got: {}",
            found.description
        );
    }

    /// Reclaiming a port nobody holds is the state the caller wanted, not
    /// an error — and it must not go looking for something to kill.
    #[test]
    fn reclaiming_a_free_port_is_a_no_op() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);

        assert!(reclaim(port, false).is_ok());
    }

    /// A child running the same binary as its parent resolves to the
    /// parent: the nginx master/worker shape, rebuilt from `cmd.exe`
    /// starting another `cmd.exe`, since that is on every Windows machine.
    #[test]
    fn a_same_binary_child_resolves_to_its_parent() {
        let mut outer = Command::new("cmd")
            .args(["/c", "cmd /c ping -n 30 127.0.0.1 >nul"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let outer_pid = Pid::from_u32(outer.id());

        let mut inner = None;
        for _ in 0..50 {
            let mut sys = System::new();
            sys.refresh_processes(ProcessesToUpdate::All, true);
            inner = sys
                .processes()
                .values()
                .find(|p| p.parent() == Some(outer_pid) && p.name().eq_ignore_ascii_case("cmd.exe"))
                .map(|p| p.pid().as_u32());
            if inner.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }

        let root = inner.map(tree_root);
        super::super::process::kill_process_tree(outer.id());
        let _ = outer.wait();

        let inner = inner.expect("the inner cmd.exe never appeared");
        assert_ne!(inner, outer.id());
        assert_eq!(root, Some(outer.id()));
    }

    #[test]
    fn a_process_launched_by_another_binary_is_its_own_root() {
        // This test process was started by cargo (or a shell), not by
        // another copy of itself.
        assert_eq!(tree_root(std::process::id()), std::process::id());
    }

    #[test]
    fn known_tools_are_named_from_their_path() {
        assert_eq!(
            label_for(Some(r"C:\laragon\bin\nginx\nginx.exe")),
            Some("Laragon")
        );
        assert_eq!(
            label_for(Some(r"C:\xampp\apache\bin\httpd.exe")),
            Some("XAMPP")
        );
        assert_eq!(label_for(Some(r"C:\Program Files\thing\a.exe")), None);
        assert_eq!(label_for(None), None);
    }

    /// Rezure's own binaries have to be recognized as ours, or its orphans
    /// get treated as somebody else's running server.
    #[test]
    fn rezure_own_binaries_are_recognized() {
        let Ok(root) = binaries::install_root() else {
            return;
        };
        let ours = root.join("nginx").join("1.25.3").join("nginx.exe");
        assert!(is_rezure_binary(&ours.display().to_string()));
        assert!(!is_rezure_binary(r"C:\laragon\bin\nginx\nginx.exe"));
    }

    /// Reclaims a port from a leftover Rezure process, end to end, against
    /// the real machine.
    ///
    /// Refuses to touch anything that isn't ours: the point is to prove the
    /// orphan path, not to kill whatever happens to be listening. Run with:
    /// `cargo test --lib services::ports::tests::reclaim_a_real_rezure_orphan -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn reclaim_a_real_rezure_orphan() {
        for port in [80, 3306, 9000] {
            let Some(found) = holder(port) else {
                println!("{port}: free");
                continue;
            };
            if found.kind != HolderKind::Rezure {
                println!("{port}: held by {:?} - leaving it alone", found.kind);
                continue;
            }

            println!("{port}: reclaiming {} (pid {})", found.name, found.pid);
            reclaim(port, false).expect("reclaiming our own orphan must succeed");
            assert!(
                holder(port).is_none(),
                "port {port} must be free once reclaimed"
            );
            println!("{port}: now free");
        }
    }

    /// What's really holding the ports Rezure wants. Run with:
    /// `cargo test --lib services::ports::tests::print_real_holders -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn print_real_holders() {
        for port in [80, 3306, 5432, 9000] {
            match holder(port) {
                Some(found) => println!(
                    "{port}: {:?} pid={} {} -> {}",
                    found.kind, found.pid, found.name, found.description
                ),
                None => println!("{port}: free"),
            }
        }
    }
}
