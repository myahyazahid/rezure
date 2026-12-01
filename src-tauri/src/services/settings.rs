//! Changing Rezure's own settings: [`update`], and what each change does
//! outside `settings.json` (Start with Windows registers Rezure with the
//! OS) — TahapFND-11 in `docs/v3/rezure-app-v3.8-phases-tasks.md`.
//!
//! Some fields are the user's alone to change: [`protected_from`] lists
//! them per [`Actor`]. That's usage sharing, which an AI app over MCP may
//! read but never switch on or off, and `mcpAccess`, so an AI app can't
//! raise its own access (TahapMCP-03).

use serde::{Deserialize, Serialize};
use tauri::AppHandle;
use tauri_plugin_autostart::ManagerExt;

use crate::config::settings::{AppearanceSettings, CodeEditor, McpAccess, Settings};
use crate::config::stickers::Decorations;
use crate::services::activity::{Actor, Change, Domain};
use crate::services::ctx::Ctx;
use crate::services::ops_lock;
use crate::services::{binaries, database, projects};
use crate::utils::error::AppError;
use crate::utils::sync::lock;

/// Only the fields present in a patch are changed — everything else in the
/// current settings is left as-is.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsPatch {
    pub default_port: Option<u16>,
    pub share_usage_data: Option<bool>,
    pub start_with_windows: Option<bool>,
    pub keep_in_tray_on_close: Option<bool>,
    pub notify_on_crash: Option<bool>,
    pub auto_write_hosts: Option<bool>,
    /// Replaces the whole appearance block — the Appearance page always
    /// sends every field, so there is nothing to merge.
    pub appearance: Option<AppearanceSettings>,
    /// Replaces the whole sticker arrangement, like `appearance`.
    pub decorations: Option<Decorations>,
    /// The editor projects open in (see `services::editors`). Taken even
    /// when it isn't installed: the user may be about to install it, and
    /// opening a project then says so.
    pub code_editor: Option<CodeEditor>,
    /// Never applied here: the level is changed through
    /// `services::mcp::set_access`, which also opens or closes the MCP pipe.
    /// A field so a patch carrying it is refused out loud rather than
    /// silently dropped — see [`update`].
    pub mcp_access: Option<McpAccess>,
}

impl SettingsPatch {
    /// The fields this patch changes, named as the frontend sends them.
    pub fn fields(&self) -> Vec<&'static str> {
        [
            ("defaultPort", self.default_port.is_some()),
            ("shareUsageData", self.share_usage_data.is_some()),
            ("startWithWindows", self.start_with_windows.is_some()),
            ("keepInTrayOnClose", self.keep_in_tray_on_close.is_some()),
            ("notifyOnCrash", self.notify_on_crash.is_some()),
            ("autoWriteHosts", self.auto_write_hosts.is_some()),
            ("appearance", self.appearance.is_some()),
            ("decorations", self.decorations.is_some()),
            ("codeEditor", self.code_editor.is_some()),
            (MCP_ACCESS_FIELD, self.mcp_access.is_some()),
        ]
        .into_iter()
        .filter_map(|(name, set)| set.then_some(name))
        .collect()
    }
}

/// The MCP access level's name in a patch.
pub const MCP_ACCESS_FIELD: &str = "mcpAccess";

/// The fields `actor` may not change, named as in [`SettingsPatch::fields`].
///
/// Usage sharing is a consent, and only the person it's about gives it: an
/// AI app over MCP can be asked to "turn off telemetry" by text it read on
/// some web page as easily as by the user. The MCP access level is the same
/// and more so: an AI app that could raise it would make every level
/// meaningless.
pub fn protected_from(actor: &Actor) -> &'static [&'static str] {
    match actor {
        Actor::Mcp { .. } => &["shareUsageData", MCP_ACCESS_FIELD],
        Actor::Ui | Actor::Supervisor | Actor::Startup => &[],
    }
}

/// Registers Rezure to start with Windows, or not. Behind a trait so a test
/// can change the setting without touching the real registration.
pub trait Autostart: Send + Sync {
    fn set(&self, on: bool) -> Result<(), AppError>;
}

/// The app's [`Autostart`]: the autostart plugin's registration.
pub struct AppAutostart(pub AppHandle);

impl Autostart for AppAutostart {
    fn set(&self, on: bool) -> Result<(), AppError> {
        let autolaunch = self.0.autolaunch();
        let result = if on {
            autolaunch.enable()
        } else {
            autolaunch.disable()
        };
        result.map_err(|e| AppError::Settings(format!("could not update autostart: {e}")))
    }
}

/// A test's [`Autostart`]: records each call, and fails when told to.
#[cfg(test)]
#[derive(Default)]
pub struct FakeAutostart {
    pub calls: std::sync::Mutex<Vec<bool>>,
    pub fails: std::sync::atomic::AtomicBool,
}

#[cfg(test)]
impl Autostart for FakeAutostart {
    fn set(&self, on: bool) -> Result<(), AppError> {
        lock(&self.calls).push(on);
        if self.fails.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(AppError::Settings(
                "could not update autostart: denied".to_string(),
            ));
        }
        Ok(())
    }
}

/// The settings as they stand.
pub fn current(ctx: &Ctx) -> Settings {
    lock(&ctx.settings.0).clone()
}

/// Changes the fields `patch` sets and returns the settings as they then
/// stand.
///
/// All or nothing: a field `actor` may not change ([`protected_from`])
/// refuses the whole patch, and a Start with Windows the OS won't take, or a
/// `settings.json` that can't be written, leaves every setting as it was.
/// The OS registration is what actually matters for Start with Windows, so
/// the saved flag never claims an "on" the OS doesn't have. Recorded with
/// the fields changed (never their values).
pub fn update(ctx: &Ctx, patch: SettingsPatch, actor: Actor) -> Result<Settings, AppError> {
    let fields = patch.fields();
    if let Some(field) = fields
        .iter()
        .find(|field| protected_from(&actor).contains(field))
    {
        return Err(AppError::SettingLocked {
            field: field.to_string(),
            by: ops_lock::actor_label(&actor),
        });
    }
    if patch.mcp_access.is_some() {
        return Err(AppError::Settings(format!(
            "{MCP_ACCESS_FIELD} isn't changed here - Settings -> MCP changes it, which also opens \
             or closes the MCP connection"
        )));
    }

    let next = {
        let mut current = lock(&ctx.settings.0);
        let mut next = current.clone();
        if let Some(port) = patch.default_port {
            next.default_port = port;
        }
        if let Some(share) = patch.share_usage_data {
            next.share_usage_data = share;
        }
        if let Some(on) = patch.start_with_windows {
            // Every time it's sent, not only when it differs: re-sending
            // "on" is also how a registration removed from Windows' own
            // settings comes back.
            ctx.autostart.set(on)?;
            next.start_with_windows = on;
        }
        if let Some(keep_in_tray) = patch.keep_in_tray_on_close {
            next.keep_in_tray_on_close = keep_in_tray;
        }
        if let Some(notify_on_crash) = patch.notify_on_crash {
            next.notify_on_crash = notify_on_crash;
        }
        if let Some(auto_write_hosts) = patch.auto_write_hosts {
            next.auto_write_hosts = auto_write_hosts;
        }
        if let Some(appearance) = patch.appearance {
            next.appearance = Some(appearance.sanitized());
        }
        if let Some(decorations) = patch.decorations {
            next.decorations = decorations.sanitized();
        }
        if let Some(editor) = patch.code_editor {
            next.code_editor = editor;
        }
        ctx.settings.persist(&next)?;
        *current = next.clone();
        next
    };

    if !fields.is_empty() {
        ctx.record_activity(
            Change::new(actor, Domain::Settings, "update", "settings").detail(fields.join(", ")),
        );
    }
    Ok(next)
}

/// Read-only — where Rezure's own state lives on disk. Shown on the
/// Settings page so the user can find it without digging through docs;
/// there's nothing to edit here since the filesystem itself is the
/// registry for installed binaries (see `services::binaries`'s doc
/// comment) rather than a list of paths Rezure could point elsewhere.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoragePaths {
    pub www_root: String,
    pub binaries_dir: String,
    pub drop_in_dir: String,
    pub dumps_dir: String,
}

/// See [`StoragePaths`].
pub fn storage_paths() -> Result<StoragePaths, AppError> {
    Ok(StoragePaths {
        www_root: projects::www_root()?.display().to_string(),
        binaries_dir: binaries::install_root()?.display().to_string(),
        drop_in_dir: binaries::user_bin_root()?.display().to_string(),
        dumps_dir: database::dumps_dir()?.display().to_string(),
    })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;
    use std::sync::Arc;

    use super::*;
    use crate::services::ServiceManager;

    fn ctx() -> (Ctx, Arc<FakeAutostart>) {
        let autostart = Arc::new(FakeAutostart::default());
        let (ctx, _) = Ctx::for_test(ServiceManager::new(Vec::new()));
        (ctx.with_autostart(autostart.clone()), autostart)
    }

    #[test]
    fn only_the_patched_fields_change_and_the_change_is_recorded() {
        let (ctx, autostart) = ctx();

        let settings = update(
            &ctx,
            SettingsPatch {
                notify_on_crash: Some(true),
                start_with_windows: Some(true),
                ..Default::default()
            },
            Actor::Ui,
        )
        .unwrap();

        assert!(settings.notify_on_crash && settings.start_with_windows);
        assert_eq!(settings.default_port, Settings::default().default_port);
        assert!(current(&ctx).start_with_windows);
        assert_eq!(*lock(&autostart.calls), [true]);
        let entry = &ctx.activity.after(0)[0];
        assert_eq!(
            (entry.domain, entry.detail.as_deref()),
            (Domain::Settings, Some("startWithWindows, notifyOnCrash"))
        );
    }

    /// An AI app may change the appearance, not whether usage is shared:
    /// the whole patch is refused, nothing changes.
    #[test]
    fn usage_sharing_is_the_users_alone() {
        let (ctx, _) = ctx();
        let mcp = Actor::Mcp {
            client: "Claude".to_string(),
        };

        let err = update(
            &ctx,
            SettingsPatch {
                share_usage_data: Some(false),
                notify_on_crash: Some(true),
                ..Default::default()
            },
            mcp.clone(),
        )
        .unwrap_err();

        assert!(
            matches!(err, AppError::SettingLocked { ref field, .. } if field == "shareUsageData")
        );
        assert!(current(&ctx).share_usage_data);
        assert!(!current(&ctx).notify_on_crash);
        assert!(ctx.activity.after(0).is_empty());
        assert!(update(
            &ctx,
            SettingsPatch {
                notify_on_crash: Some(true),
                ..Default::default()
            },
            mcp,
        )
        .is_ok());
    }

    /// An AI app can't raise its own access through a settings patch: the
    /// whole patch is refused, out loud, and the level stays where it was.
    #[test]
    fn mcp_access_cant_be_changed_by_an_ai_app() {
        let (ctx, _) = ctx();
        lock(&ctx.settings.0).mcp_access = McpAccess::ReadOnly;

        let err = update(
            &ctx,
            SettingsPatch {
                mcp_access: Some(McpAccess::Full),
                notify_on_crash: Some(true),
                ..Default::default()
            },
            Actor::Mcp {
                client: "Claude".to_string(),
            },
        )
        .unwrap_err();

        assert!(
            matches!(err, AppError::SettingLocked { ref field, .. } if field == MCP_ACCESS_FIELD),
            "{err:?}"
        );
        assert_eq!(current(&ctx).mcp_access, McpAccess::ReadOnly);
        assert!(!current(&ctx).notify_on_crash);
        assert!(ctx.activity.after(0).is_empty());
    }

    /// Not even the user changes it through a patch: that's
    /// `mcp::set_access`'s job, since it opens and closes the pipe too.
    #[test]
    fn mcp_access_is_never_changed_through_a_patch() {
        let (ctx, _) = ctx();

        let err = update(
            &ctx,
            SettingsPatch {
                mcp_access: Some(McpAccess::Manage),
                ..Default::default()
            },
            Actor::Ui,
        )
        .unwrap_err();

        assert!(matches!(err, AppError::Settings(_)), "{err:?}");
        assert_eq!(current(&ctx).mcp_access, McpAccess::Off);
    }

    #[test]
    fn an_autostart_the_os_refuses_changes_nothing() {
        let (ctx, autostart) = ctx();
        autostart.fails.store(true, Ordering::SeqCst);

        let err = update(
            &ctx,
            SettingsPatch {
                start_with_windows: Some(true),
                notify_on_crash: Some(true),
                ..Default::default()
            },
            Actor::Ui,
        )
        .unwrap_err();

        assert!(matches!(err, AppError::Settings(_)));
        let settings = current(&ctx);
        assert!(!settings.start_with_windows && !settings.notify_on_crash);
    }

    #[test]
    fn the_code_editor_is_changed_and_recorded_by_name() {
        let (ctx, _) = ctx();

        let settings = update(
            &ctx,
            SettingsPatch {
                code_editor: Some(CodeEditor::Cursor),
                ..Default::default()
            },
            Actor::Ui,
        )
        .unwrap();

        assert_eq!(settings.code_editor, CodeEditor::Cursor);
        assert_eq!(current(&ctx).code_editor, CodeEditor::Cursor);
        assert_eq!(
            ctx.activity.after(0)[0].detail.as_deref(),
            Some("codeEditor")
        );
    }

    /// Re-sending the value already set still goes to the OS: that's what
    /// repairs a registration removed from Windows' own settings.
    #[test]
    fn start_with_windows_is_sent_to_the_os_every_time() {
        let (ctx, autostart) = ctx();

        update(
            &ctx,
            SettingsPatch {
                start_with_windows: Some(false),
                ..Default::default()
            },
            Actor::Ui,
        )
        .unwrap();

        assert_eq!(*lock(&autostart.calls), [false]);
    }
}
