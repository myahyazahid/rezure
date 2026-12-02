//! User-facing settings, persisted as JSON — the single source of truth for
//! everything on the Settings page, plus the active PHP version (`services::php`
//! previously kept that in process-only memory).
//!
//! Loaded once at startup into [`SettingsState`] (managed Tauri state) per
//! `CLAUDE.md`'s "config is a single source of truth" rule — commands read
//! and write the in-memory copy, and every write is mirrored to disk.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::config::stickers::{self, Decorations};
use crate::utils::error::AppError;
use crate::utils::paths;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub default_port: u16,
    /// Anonymous usage data. On by default, and no longer exposed in the UI
    /// — the Settings toggle was deliberately removed. The field stays here,
    /// serialized, so `settings.json` remains the way to turn it off: set
    /// `"shareUsageData": false` and restart. `serde`'s default applies only
    /// to a file that never mentioned it, so anyone who had already switched
    /// it off keeps that choice.
    #[serde(default = "default_share_usage_data")]
    pub share_usage_data: bool,
    /// Mirrors `services::php`'s in-memory active version so it survives a
    /// restart. `None` until the user has switched at least once.
    pub active_php_version: Option<String>,
    /// Same idea, for `services::node`. `#[serde(default)]` so a
    /// `settings.json` written before this field existed still loads.
    #[serde(default)]
    pub active_node_version: Option<String>,
    /// Same again, for `services::postgres`.
    #[serde(default)]
    pub active_postgres_version: Option<String>,
    /// Registers Rezure with Windows to launch at sign-in, via
    /// `tauri-plugin-autostart`. Kept here (rather than only asking the OS)
    /// so the Settings toggle reflects intent even if `lib.rs`'s startup
    /// reconciliation hasn't run yet.
    #[serde(default)]
    pub start_with_windows: bool,
    /// When true, closing the main window hides it instead of quitting —
    /// services keep running and the app is reachable from the tray icon.
    #[serde(default)]
    pub keep_in_tray_on_close: bool,
    /// Shows an OS notification the moment a running service is found to
    /// have exited on its own (see `services::process::ProcessService`'s
    /// crash sink).
    #[serde(default)]
    pub notify_on_crash: bool,
    /// When true, `lib.rs`'s startup runs one background hosts-file sync so
    /// new project domains resolve without a manual "Sync hosts" click —
    /// still at most one UAC prompt per session, never mid-workflow. See
    /// `services::hosts`'s module doc for why sync is otherwise never
    /// automatic.
    #[serde(default)]
    pub auto_write_hosts: bool,
    /// The Appearance page's choices. `None` until the user (or the
    /// frontend's one-time migration of the old `localStorage` theme key)
    /// has saved one — the frontend needs to tell "never chosen" apart from
    /// "chose the defaults" to know whether that migration still has to run.
    /// Read leniently: a malformed value costs the user their theme, never
    /// the rest of their settings.
    #[serde(default, deserialize_with = "lenient_appearance")]
    pub appearance: Option<AppearanceSettings>,
    /// Stickers placed from the Decorations page. Sanitized on the way in
    /// (see `config::stickers`), so what is in memory is always drawable.
    #[serde(default, deserialize_with = "stickers::lenient_decorations")]
    pub decorations: Decorations,
    /// Services taken off the Services page with Manage services, by id.
    /// See `services::service_visibility` for why it lists the removed ones
    /// rather than the kept ones.
    #[serde(default)]
    pub hidden_services: Vec<String>,
    /// Services started as soon as Rezure opens, by id — see
    /// `services::start_on_launch`. Together with `start_with_windows` and
    /// `keep_in_tray_on_close`, what keeps a database up for something
    /// outside Rezure that expects it from boot (an app installed as a
    /// Windows service, like Odoo).
    #[serde(default)]
    pub start_on_launch: Vec<String>,
    /// Whether startup has already turned "Use Rezure's PHP everywhere" on
    /// once (see `lib.rs`). On by default, regardless of other PHP installs:
    /// a user who never found the switch got Laragon's `php` in their
    /// terminal and Rezure's on their sites, which is the version mix-up the
    /// feature exists to prevent. Recorded so a user who turns it off
    /// afterwards stays off. `#[serde(default)]` makes an upgraded install
    /// read `false`, so it gets the same one-time switch-on.
    #[serde(default)]
    pub php_path_auto_enabled: bool,
    /// The editor a project's "Open in editor" button opens it in (see
    /// `services::editors`). Read leniently like `appearance`: an editor
    /// removed in a later version falls back to VS Code instead of making
    /// the whole file unreadable.
    #[serde(default, deserialize_with = "lenient")]
    pub code_editor: CodeEditor,
    /// How much an AI app connected over MCP may do (v3.9) — see
    /// `services::mcp::access`. `Off` for a fresh install and for one
    /// upgraded from a version without the field; read leniently, so an
    /// unknown value falls back to `Off`, never to more access. Changed only
    /// through `services::mcp::set_access`, by the user.
    #[serde(default, deserialize_with = "lenient")]
    pub mcp_access: McpAccess,
}

/// How much an AI app connected over MCP may do, chosen in Settings → MCP.
/// Ordered: each level allows everything the one before it does.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "camelCase")]
pub enum McpAccess {
    /// No MCP at all: the pipe isn't even opened. The default.
    #[default]
    Off,
    /// Read tools, resources and prompts only — help troubleshooting.
    ReadOnly,
    /// Also manage services, versions, projects and sharing. Destructive
    /// actions need the user's approval, call by call.
    Manage,
    /// Everything, with no approval from Rezure — destructive actions and
    /// tools that send data out included.
    Full,
}

impl McpAccess {
    /// Every level, lowest first.
    pub const ALL: [McpAccess; 4] = [
        McpAccess::Off,
        McpAccess::ReadOnly,
        McpAccess::Manage,
        McpAccess::Full,
    ];

    /// How the level reads in a sentence and in Settings. `Manage` is shown
    /// as "Auto (safe)": the AI app acts on its own, and only what can't be
    /// undone waits for the user. Only the label changed; the stored value
    /// is still `manage`.
    pub fn label(self) -> &'static str {
        match self {
            McpAccess::Off => "Off",
            McpAccess::ReadOnly => "Read-only",
            McpAccess::Manage => "Auto (safe)",
            McpAccess::Full => "Full access",
        }
    }

    /// The level as telemetry names it (`mcp.access_changed`): stable,
    /// whatever the label says.
    pub fn telemetry_id(self) -> &'static str {
        match self {
            McpAccess::Off => "off",
            McpAccess::ReadOnly => "read_only",
            McpAccess::Manage => "manage",
            McpAccess::Full => "full",
        }
    }
}

/// The code editors a project can be opened in, chosen on the Settings
/// page. Only the closed list of names that may be stored: where each one
/// is installed and how it's started lives in `services::editors`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CodeEditor {
    /// Stored as `"vscode"`. The default: the editor most of Rezure's users
    /// already have.
    #[default]
    Vscode,
    Cursor,
    Windsurf,
    Zed,
    /// Sublime Text.
    Sublime,
    /// Stored as `"phpstorm"`.
    PhpStorm,
}

impl CodeEditor {
    /// Every editor, in the order the Settings page offers them.
    pub const ALL: [CodeEditor; 6] = [
        CodeEditor::Vscode,
        CodeEditor::Cursor,
        CodeEditor::Windsurf,
        CodeEditor::Zed,
        CodeEditor::Sublime,
        CodeEditor::PhpStorm,
    ];
}

/// Light, dark, or whatever Windows is set to. Light is the default on
/// purpose — a first launch looks the same for everyone, and following the
/// OS is an opt-in choice.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    #[default]
    Light,
    Dark,
    System,
}

/// The decoration themes, one per category on the Appearance page. The
/// colours themselves live in the frontend's `main.css`; this is only the
/// closed list of names that may be stored.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemePreset {
    /// Category "Default".
    Rezure,
    /// Category "Girls".
    Blossom,
    /// Category "Girls", the more see-through glass variant. Stored as
    /// `"softpink"`.
    SoftPink,
    /// Category "Mens".
    Midnight,
    /// Category "Mens": deep navy with gold, as opposed to Midnight's
    /// bright blue and teal.
    Navy,
    /// Category "Girls": violet, moon and stars. The theme a new install
    /// (or a stored theme Rezure no longer knows) gets.
    #[default]
    Lavender,
    /// Category "Girls": peach and cream, hearts.
    Peach,
    /// Category "Girls": mint and sage, leaves.
    Matcha,
    /// Category "Mens": graphite and orange, carbon-fibre weave.
    Carbon,
    /// Category "Mens": olive and deep green, contour lines.
    Forest,
    /// Category "Mens": neon green on black, scanlines.
    Terminal,
    /// Category "Default": the clearest glass, over an iridescent backdrop.
    /// Stored as `"fullglass"`.
    FullGlass,
    /// Category "Default": Full Glass without the colour — clear glass on
    /// white. Stored as `"clearglass"`.
    ClearGlass,
    /// Category "Default": sky-tinted frosted glass over a dusk sky, always
    /// with white text. Stored as `"skyglass"`.
    SkyGlass,
    /// Category "Default": solid surfaces and hard edges instead of glass,
    /// for legibility. Stored as `"highcontrast"`.
    HighContrast,
    /// Category "Default": teal and violet northern lights.
    Aurora,
    /// Category "Girls": honey and cream, honeycombs.
    Honey,
    /// Category "Girls": raspberry and plum, berries.
    Berry,
    /// Category "Mens": magenta and sunset orange, retro grid.
    Synthwave,
    /// Category "Mens": icy cyan and snow white, snowflakes.
    Arctic,
    /// Category "Developer": the Nord editor palette.
    Nord,
    /// Category "Developer": the Catppuccin palette (Latte light, Mocha dark).
    Catppuccin,
    /// Category "Developer": the Dracula palette.
    Dracula,
    /// Category "Developer": the Gruvbox palette.
    Gruvbox,
    /// Category "Developer": the Tokyo Night palette. Stored as
    /// `"tokyonight"`.
    TokyoNight,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AppearanceSettings {
    /// No longer offered on the Appearance page — the title bar's Light/Dark
    /// button is the control now — but kept, so "system" chosen earlier (or
    /// set in the file) still works.
    #[serde(deserialize_with = "lenient")]
    pub mode: ThemeMode,
    #[serde(deserialize_with = "lenient")]
    pub theme: ThemePreset,
    /// The theme's background pattern (petals, grid). The backdrop colours
    /// stay either way.
    pub show_decoration: bool,
    /// Whole-window brightness, in percent ([`BRIGHTNESS_RANGE`]).
    pub brightness: u16,
    /// Colour intensity, in percent ([`SATURATION_RANGE`]): below 100 is more
    /// muted, above is more vivid.
    pub saturation: u16,
    /// How much solid colour is laid over the theme's glass, in percent
    /// ([`GLASS_SOLIDITY_RANGE`]): 0 is the theme as designed, higher makes
    /// panels more opaque and text easier to read over busy backdrops.
    pub glass_solidity: u16,
    /// Webview zoom, in percent ([`UI_SCALE_RANGE`]).
    pub ui_scale: u16,
    /// Turns transitions and animations off inside the app.
    pub reduce_motion: bool,
}

pub const BRIGHTNESS_RANGE: (u16, u16) = (70, 120);
pub const SATURATION_RANGE: (u16, u16) = (50, 150);
pub const GLASS_SOLIDITY_RANGE: (u16, u16) = (0, 60);
pub const UI_SCALE_RANGE: (u16, u16) = (80, 130);

impl Default for AppearanceSettings {
    fn default() -> Self {
        Self {
            mode: ThemeMode::default(),
            theme: ThemePreset::default(),
            show_decoration: true,
            brightness: 100,
            saturation: 100,
            glass_solidity: 0,
            ui_scale: 100,
            reduce_motion: false,
        }
    }
}

impl AppearanceSettings {
    /// Clamps every adjustment into its range, so a hand-edited file can't
    /// black the window out or zoom it unusably far.
    pub fn sanitized(mut self) -> Self {
        let clamp = |v: u16, (lo, hi): (u16, u16)| v.clamp(lo, hi);
        self.brightness = clamp(self.brightness, BRIGHTNESS_RANGE);
        self.saturation = clamp(self.saturation, SATURATION_RANGE);
        self.glass_solidity = clamp(self.glass_solidity, GLASS_SOLIDITY_RANGE);
        self.ui_scale = clamp(self.ui_scale, UI_SCALE_RANGE);
        self
    }
}

/// `Settings::appearance`'s reader: [`lenient`], then [`AppearanceSettings::sanitized`].
fn lenient_appearance<'de, D>(deserializer: D) -> Result<Option<AppearanceSettings>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(lenient::<D, Option<AppearanceSettings>>(deserializer)?.map(AppearanceSettings::sanitized))
}

/// Deserializes `T`, falling back to its default when the stored value is
/// not one it recognizes — a theme removed in a later version, or a typo
/// made by hand in `settings.json`. Without this, one unknown string would
/// make the whole file unreadable and reset every other setting.
fn lenient<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned + Default,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).unwrap_or_else(|err| {
        log::warn!("ignoring unrecognized setting: {err}");
        T::default()
    }))
}

/// Usage data is on for a fresh install. Kept as a named function rather than
/// a literal because `serde` needs one anyway, and because it puts the default
/// in a single place that both `Default` and a settings file missing the key
/// resolve through.
fn default_share_usage_data() -> bool {
    true
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            default_port: 80,
            share_usage_data: default_share_usage_data(),
            active_php_version: None,
            active_node_version: None,
            active_postgres_version: None,
            start_with_windows: false,
            keep_in_tray_on_close: false,
            notify_on_crash: false,
            auto_write_hosts: false,
            appearance: None,
            decorations: Decorations::default(),
            hidden_services: Vec::new(),
            start_on_launch: Vec::new(),
            php_path_auto_enabled: false,
            code_editor: CodeEditor::default(),
            mcp_access: McpAccess::default(),
        }
    }
}

/// `%APPDATA%\Rezure\settings.json`.
pub fn path() -> Result<PathBuf, AppError> {
    Ok(paths::etc()?.join("settings.json"))
}

/// Reads settings from disk, falling back to defaults if the file is
/// missing or unreadable — corrupt settings must never block startup.
pub fn load() -> Settings {
    load_from(&match path() {
        Ok(path) => path,
        Err(err) => {
            log::warn!("could not resolve settings path, using defaults: {err}");
            return Settings::default();
        }
    })
}

fn load_from(path: &Path) -> Settings {
    let content = match std::fs::read_to_string(path) {
        Ok(content) => content,
        Err(_) => return Settings::default(),
    };
    match serde_json::from_str(&content) {
        Ok(settings) => settings,
        Err(err) => {
            log::warn!(
                "settings file at {} is unreadable, using defaults: {err}",
                path.display()
            );
            Settings::default()
        }
    }
}

pub fn save(settings: &Settings) -> Result<(), AppError> {
    save_to(&path()?, settings)
}

fn save_to(path: &Path, settings: &Settings) -> Result<(), AppError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| {
            AppError::Settings(format!("could not create {}: {e}", parent.display()))
        })?;
    }
    let json = serde_json::to_string_pretty(settings)
        .map_err(|e| AppError::Settings(format!("could not serialize settings: {e}")))?;
    std::fs::write(path, json)
        .map_err(|e| AppError::Settings(format!("could not write {}: {e}", path.display())))
}

/// Tauri-managed state holding the settings loaded at startup.
///
/// A cheap handle: every clone shares the same settings, so the copy an
/// action function carries in its `Ctx` (see `services::ctx`) sees the same
/// value as the one commands get through `State`.
///
/// The second field says where a change is written: `settings.json`, or
/// nowhere for a test's copy (see [`SettingsState::in_memory`]). Write
/// through [`SettingsState::persist`] rather than [`save`] directly, so a
/// test can exercise a change without touching the user's file.
#[derive(Clone)]
pub struct SettingsState(pub Arc<Mutex<Settings>>, Persistence);

/// Where [`SettingsState::persist`] writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Persistence {
    /// `settings.json` — see [`path`].
    Disk,
    /// Nowhere: the settings live only as long as the state.
    Memory,
}

impl SettingsState {
    pub fn new(settings: Settings) -> Self {
        Self(Arc::new(Mutex::new(settings)), Persistence::Disk)
    }

    /// Settings that are never written anywhere, for a test.
    pub fn in_memory(settings: Settings) -> Self {
        Self(Arc::new(Mutex::new(settings)), Persistence::Memory)
    }

    /// Writes `next` where these settings live. The caller then makes it
    /// current, under the same lock it read the old value with, so a failed
    /// write changes nothing.
    pub fn persist(&self, next: &Settings) -> Result<(), AppError> {
        match self.1 {
            Persistence::Disk => save(next),
            Persistence::Memory => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "rezure-test-settings-{name}-{}.json",
            std::process::id()
        ))
    }

    /// Two rules, and the second is the one that is easy to get wrong: a
    /// fresh install shares usage data, but a file that already says `false`
    /// — written when the UI still had a toggle — keeps saying `false`. With
    /// the toggle gone, silently flipping that back on would take away a
    /// choice the user has no way to make again.
    #[test]
    fn usage_data_is_on_by_default_but_an_explicit_opt_out_survives() {
        let path = temp_path("usage-data");
        let _ = std::fs::remove_file(&path);
        assert!(load_from(&path).share_usage_data, "fresh install is on");

        std::fs::write(&path, r#"{"defaultPort":80,"shareUsageData":false}"#).unwrap();
        assert!(
            !load_from(&path).share_usage_data,
            "an explicit opt-out must not be overwritten by the default"
        );

        // A file written before this field existed gets the default.
        std::fs::write(&path, r#"{"defaultPort":80}"#).unwrap();
        assert!(load_from(&path).share_usage_data);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn missing_file_falls_back_to_defaults() {
        let path = temp_path("missing");
        let _ = std::fs::remove_file(&path);
        let settings = load_from(&path);
        assert_eq!(settings.default_port, 80);
        // On unless a file says otherwise - there is no UI switch any more.
        assert!(settings.share_usage_data);
        assert_eq!(settings.active_php_version, None);
        assert_eq!(settings.active_node_version, None);
        assert!(!settings.start_with_windows);
        assert!(!settings.keep_in_tray_on_close);
        assert!(!settings.notify_on_crash);
        assert!(!settings.auto_write_hosts);
    }

    /// A `settings.json` written before these fields existed must still load
    /// cleanly, picking up their defaults rather than failing to parse.
    #[test]
    fn settings_file_missing_new_fields_falls_back_to_their_defaults() {
        let path = temp_path("legacy");
        std::fs::write(
            &path,
            r#"{"defaultPort":80,"shareUsageData":false,"activePhpVersion":null}"#,
        )
        .unwrap();
        let settings = load_from(&path);
        assert!(!settings.start_with_windows);
        assert!(!settings.auto_write_hosts);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn corrupt_file_falls_back_to_defaults_instead_of_panicking() {
        let path = temp_path("corrupt");
        std::fs::write(&path, "{ not json").unwrap();
        let settings = load_from(&path);
        assert_eq!(settings.default_port, 80);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn save_then_load_round_trips() {
        let path = temp_path("roundtrip");
        let settings = Settings {
            default_port: 8080,
            share_usage_data: true,
            active_php_version: Some("8.3.33".to_string()),
            active_node_version: Some("22.11.0".to_string()),
            active_postgres_version: Some("18.6".to_string()),
            start_with_windows: true,
            keep_in_tray_on_close: true,
            notify_on_crash: true,
            auto_write_hosts: true,
            php_path_auto_enabled: true,
            appearance: Some(AppearanceSettings {
                mode: ThemeMode::System,
                theme: ThemePreset::Blossom,
                show_decoration: false,
                brightness: 90,
                saturation: 120,
                glass_solidity: 30,
                ui_scale: 110,
                reduce_motion: true,
            }),
            decorations: Decorations {
                visible: false,
                animate: false,
                stickers: vec![stickers::Sticker {
                    id: "s1".to_string(),
                    kind: stickers::StickerArt::Builtin(stickers::StickerKind::Bow),
                    x: 12.5,
                    y: 80.0,
                    size: 9.0,
                    rotation: -12.0,
                    flip: true,
                }],
            },
            hidden_services: vec!["sqlserver".to_string()],
            start_on_launch: vec!["postgres".to_string()],
            code_editor: CodeEditor::PhpStorm,
            mcp_access: McpAccess::Manage,
        };
        save_to(&path, &settings).unwrap();
        let loaded = load_from(&path);
        assert_eq!(loaded.default_port, 8080);
        assert!(loaded.share_usage_data);
        assert_eq!(loaded.active_php_version.as_deref(), Some("8.3.33"));
        assert_eq!(loaded.active_node_version.as_deref(), Some("22.11.0"));
        assert_eq!(loaded.active_postgres_version.as_deref(), Some("18.6"));
        assert!(loaded.start_with_windows);
        assert!(loaded.keep_in_tray_on_close);
        assert!(loaded.notify_on_crash);
        assert!(loaded.auto_write_hosts);
        assert_eq!(loaded.appearance, settings.appearance);
        assert_eq!(loaded.decorations, settings.decorations);
        assert_eq!(loaded.hidden_services, ["sqlserver"]);
        assert_eq!(loaded.start_on_launch, ["postgres"]);
        assert_eq!(loaded.code_editor, CodeEditor::PhpStorm);
        assert_eq!(loaded.mcp_access, McpAccess::Manage);
        std::fs::remove_file(&path).unwrap();
    }

    /// MCP is off for a fresh install, for a file written before the field
    /// existed (an upgrade from 3.8), and for a value Rezure doesn't know:
    /// an unreadable level must never read as more access.
    #[test]
    fn mcp_access_is_off_unless_a_known_level_was_saved() {
        let path = temp_path("mcp-access");
        let _ = std::fs::remove_file(&path);
        assert_eq!(load_from(&path).mcp_access, McpAccess::Off);

        std::fs::write(&path, r#"{"defaultPort":80,"shareUsageData":true}"#).unwrap();
        assert_eq!(load_from(&path).mcp_access, McpAccess::Off);

        std::fs::write(&path, r#"{"defaultPort":80,"mcpAccess":"godMode"}"#).unwrap();
        let settings = load_from(&path);
        assert_eq!(settings.mcp_access, McpAccess::Off);
        assert_eq!(settings.default_port, 80);

        for level in McpAccess::ALL {
            let json = serde_json::to_string(&level).unwrap();
            std::fs::write(&path, format!(r#"{{"defaultPort":80,"mcpAccess":{json}}}"#)).unwrap();
            assert_eq!(load_from(&path).mcp_access, level, "{json}");
        }
        assert_eq!(
            serde_json::to_string(&McpAccess::ReadOnly).unwrap(),
            r#""readOnly""#
        );

        let _ = std::fs::remove_file(&path);
    }

    /// VS Code until chosen otherwise. Every name the frontend can send
    /// (`CodeEditor` in `src/types/settings.ts`) parses to itself, and one
    /// Rezure doesn't know falls back to VS Code without costing the rest
    /// of the file.
    #[test]
    fn code_editor_defaults_to_vscode_and_unknown_names_fall_back() {
        let path = temp_path("code-editor");
        std::fs::write(&path, r#"{"defaultPort":80}"#).unwrap();
        assert_eq!(load_from(&path).code_editor, CodeEditor::Vscode);

        for (name, expected) in [
            ("vscode", CodeEditor::Vscode),
            ("cursor", CodeEditor::Cursor),
            ("windsurf", CodeEditor::Windsurf),
            ("zed", CodeEditor::Zed),
            ("sublime", CodeEditor::Sublime),
            ("phpstorm", CodeEditor::PhpStorm),
        ] {
            std::fs::write(
                &path,
                format!(r#"{{"defaultPort":80,"codeEditor":"{name}"}}"#),
            )
            .unwrap();
            assert_eq!(load_from(&path).code_editor, expected, "{name}");
        }
        assert_eq!(CodeEditor::ALL.len(), 6, "a new editor goes in ALL too");

        std::fs::write(&path, r#"{"defaultPort":8080,"codeEditor":"notepad"}"#).unwrap();
        let settings = load_from(&path);
        assert_eq!(settings.default_port, 8080);
        assert_eq!(settings.code_editor, CodeEditor::Vscode);
        std::fs::remove_file(&path).unwrap();
    }

    /// `None` means "never chosen", which is what tells the frontend to
    /// migrate the theme it used to keep in `localStorage`.
    #[test]
    fn appearance_is_unset_until_saved() {
        let path = temp_path("appearance-unset");
        std::fs::write(&path, r#"{"defaultPort":80}"#).unwrap();
        assert_eq!(load_from(&path).appearance, None);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn appearance_round_trips_in_its_json_shape() {
        let path = temp_path("appearance-shape");
        std::fs::write(
            &path,
            r#"{"defaultPort":80,"appearance":{"mode":"dark","theme":"midnight","showDecoration":false}}"#,
        )
        .unwrap();
        assert_eq!(
            load_from(&path).appearance,
            Some(AppearanceSettings {
                mode: ThemeMode::Dark,
                theme: ThemePreset::Midnight,
                show_decoration: false,
                ..AppearanceSettings::default()
            })
        );
        std::fs::remove_file(&path).unwrap();
    }

    /// An unknown theme or mode (removed in a later version, or mistyped by
    /// hand) falls back to the default for that one field — it must not make
    /// the file unreadable and reset every other setting with it.
    #[test]
    fn unknown_appearance_values_fall_back_without_losing_other_settings() {
        let path = temp_path("appearance-unknown");
        std::fs::write(
            &path,
            r#"{"defaultPort":8080,"appearance":{"mode":"sepia","theme":"neon"}}"#,
        )
        .unwrap();
        let settings = load_from(&path);
        assert_eq!(settings.default_port, 8080);
        assert_eq!(settings.appearance, Some(AppearanceSettings::default()));

        // The one multi-word theme: its stored name is what the frontend's
        // `data-theme` and CSS selector use.
        std::fs::write(
            &path,
            r#"{"defaultPort":80,"appearance":{"theme":"softpink"}}"#,
        )
        .unwrap();
        assert_eq!(
            load_from(&path).appearance.map(|a| a.theme),
            Some(ThemePreset::SoftPink)
        );
        std::fs::write(&path, r#"{"defaultPort":80,"appearance":{"theme":"navy"}}"#).unwrap();
        assert_eq!(
            load_from(&path).appearance.map(|a| a.theme),
            Some(ThemePreset::Navy)
        );

        // Every theme name the frontend can send (`ThemePreset` in
        // `src/types/settings.ts`) must parse to itself, not fall back.
        for (name, expected) in [
            ("rezure", ThemePreset::Rezure),
            ("blossom", ThemePreset::Blossom),
            ("softpink", ThemePreset::SoftPink),
            ("lavender", ThemePreset::Lavender),
            ("peach", ThemePreset::Peach),
            ("matcha", ThemePreset::Matcha),
            ("midnight", ThemePreset::Midnight),
            ("navy", ThemePreset::Navy),
            ("carbon", ThemePreset::Carbon),
            ("forest", ThemePreset::Forest),
            ("terminal", ThemePreset::Terminal),
            ("fullglass", ThemePreset::FullGlass),
            ("clearglass", ThemePreset::ClearGlass),
            ("skyglass", ThemePreset::SkyGlass),
            ("highcontrast", ThemePreset::HighContrast),
            ("aurora", ThemePreset::Aurora),
            ("honey", ThemePreset::Honey),
            ("berry", ThemePreset::Berry),
            ("synthwave", ThemePreset::Synthwave),
            ("arctic", ThemePreset::Arctic),
            ("nord", ThemePreset::Nord),
            ("catppuccin", ThemePreset::Catppuccin),
            ("dracula", ThemePreset::Dracula),
            ("gruvbox", ThemePreset::Gruvbox),
            ("tokyonight", ThemePreset::TokyoNight),
        ] {
            let json = format!(r#"{{"defaultPort":80,"appearance":{{"theme":"{name}"}}}}"#);
            std::fs::write(&path, json).unwrap();
            assert_eq!(
                load_from(&path).appearance.map(|a| a.theme),
                Some(expected),
                "{name}"
            );
        }

        std::fs::write(&path, r#"{"defaultPort":8080,"appearance":"pink"}"#).unwrap();
        let settings = load_from(&path);
        assert_eq!(settings.default_port, 8080);
        assert_eq!(settings.appearance, None);
        std::fs::remove_file(&path).unwrap();
    }

    /// Out-of-range adjustments are pulled back into range rather than
    /// trusted — a brightness of 0 would leave the user with a black window.
    #[test]
    fn appearance_adjustments_are_clamped() {
        let path = temp_path("appearance-clamp");
        std::fs::write(
            &path,
            r#"{"defaultPort":80,"appearance":{"brightness":0,"saturation":900,"glassSolidity":100,"uiScale":10}}"#,
        )
        .unwrap();
        let a = load_from(&path).appearance.unwrap();
        assert_eq!(a.brightness, BRIGHTNESS_RANGE.0);
        assert_eq!(a.saturation, SATURATION_RANGE.1);
        assert_eq!(a.glass_solidity, GLASS_SOLIDITY_RANGE.1);
        assert_eq!(a.ui_scale, UI_SCALE_RANGE.0);
        assert!(!a.reduce_motion);
        std::fs::remove_file(&path).unwrap();
    }
}
