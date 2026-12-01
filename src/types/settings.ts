import type { McpAccess } from '@/types/mcp'

export type DomainSuffix = 'test' | 'local' | 'dev'

export type ThemeMode = 'light' | 'dark' | 'system'

/** Mirrors `config::settings::ThemePreset`; the colours live in `main.css`. */
export type ThemePreset =
  | 'rezure'
  | 'fullglass'
  | 'clearglass'
  | 'skyglass'
  | 'blossom'
  | 'softpink'
  | 'lavender'
  | 'peach'
  | 'matcha'
  | 'midnight'
  | 'navy'
  | 'carbon'
  | 'forest'
  | 'terminal'
  | 'highcontrast'
  | 'aurora'
  | 'honey'
  | 'berry'
  | 'synthwave'
  | 'arctic'
  | 'nord'
  | 'catppuccin'
  | 'dracula'
  | 'gruvbox'
  | 'tokyonight'

export interface AppearanceSettings {
  mode: ThemeMode
  theme: ThemePreset
  showDecoration: boolean
  /** Percent, 70–120. */
  brightness: number
  /** Percent, 50–150. */
  saturation: number
  /** Percent of solid colour over the glass, 0–60. */
  glassSolidity: number
  /** Webview zoom in percent, 80–130. */
  uiScale: number
  reduceMotion: boolean
}

/** Mirrors `config::stickers::StickerKind`; art in `src/assets/stickers/<kind>.svg`
 *  (Classic) and `src/assets/stickers/live/<kind>.svg` (Live, animated). */
export type StickerKind = ClassicStickerKind | LiveStickerKind

export type ClassicStickerKind =
  | 'bow'
  | 'heart'
  | 'sparkle'
  | 'star'
  | 'sakura'
  | 'cloud'
  | 'strawberry'
  | 'cat'
  | 'butterfly'
  | 'rainbow'
  | 'crown'
  | 'cherry'
  | 'gamepad'
  | 'rocket'
  | 'bolt'
  | 'flame'
  | 'coffee'
  | 'terminal'
  | 'football'
  | 'headphones'
  | 'shield'
  | 'robot'
  | 'planet'
  | 'sunglasses'

export type LiveStickerKind =
  | 'baby-chick'
  | 'baby-panda'
  | 'baby-frog'
  | 'baby-kitten'
  | 'baby-hedgehog'
  | 'baby-hamster'
  | 'baby-penguin'
  | 'baby-bunny'
  | 'baby-lion'
  | 'baby-trex'
  | 'baby-duck'
  | 'baby-capybara'
  | 'baby-bear'
  | 'baby-piglet'
  | 'baby-puppy'
  | 'baby-seal'
  | 'baby-axolotl'
  | 'baby-koala'
  | 'baby-otter'
  | 'baby-sloth'
  | 'baby-whale'
  | 'baby-kitsune'
  | 'baby-bee'
  | 'baby-bat'
  | 'baby-owl'
  | 'baby-arctic-fox'
  | 'baby-crab'
  | 'baby-snail'
  | 'baby-octopus'
  | 'baby-red-panda'
  | 'baby-turtle'
  | 'baby-elephant'
  | 'baby-jellyfish'
  | 'baby-lamb'
  | 'baby-unicorn'
  | 'baby-kitty'

/** A sticker downloaded from Decorations → Browse: `saved:` plus its catalog id.
 *  Mirrors `config::stickers::StickerArt::Saved`. */
export type SavedStickerKind = `saved:${string}`

/** What a placed sticker shows — art that ships with the app, or a download. */
export type StickerArt = StickerKind | SavedStickerKind

/** A placed sticker. Position and size are percentages of the window, so the
 *  Decorations preview and the real window agree at any size. */
export interface Sticker {
  id: string
  kind: StickerArt
  /** Centre, 0–100 % of the window. */
  x: number
  y: number
  /** Width, % of the window's width. */
  size: number
  /** Degrees, -180–180. */
  rotation: number
  flip: boolean
}

export interface Decorations {
  visible: boolean
  /** Whether Live stickers move (they are also still while Reduce motion is on). */
  animate: boolean
  /** Paint order: later entries are drawn on top. */
  stickers: Sticker[]
}

/** Mirrors `config::settings::CodeEditor`: the editor a project's "Open in
 *  editor" button opens it in. */
export type CodeEditor = 'vscode' | 'cursor' | 'windsurf' | 'zed' | 'sublime' | 'phpstorm'

/** One editor in the Settings list - `services::editors::EditorInfo`. */
export interface CodeEditorInfo {
  id: CodeEditor
  name: string
  /** Found on this machine. One that isn't can still be chosen. */
  installed: boolean
  /** The editor's own icon as a `data:` URL, read out of its `.exe`. `null`
   *  when it isn't installed or has none - draw a generic glyph instead. */
  icon: string | null
}

export interface Settings {
  defaultPort: number
  shareUsageData: boolean
  activePhpVersion: string | null
  activeNodeVersion: string | null
  activePostgresVersion: string | null
  startWithWindows: boolean
  keepInTrayOnClose: boolean
  notifyOnCrash: boolean
  autoWriteHosts: boolean
  /** `null` until an appearance has been saved — see `stores/appearance.ts`. */
  appearance: AppearanceSettings | null
  decorations: Decorations
  /** Ids removed from the Services page with Manage services. */
  hiddenServices: string[]
  /** Ids started as soon as Rezure opens — see `services::start_on_launch`. */
  startOnLaunch: string[]
  /** Whether startup already turned "Use Rezure's PHP everywhere" on once. */
  phpPathAutoEnabled: boolean
  codeEditor: CodeEditor
  /** Changed only through `set_mcp_access` — see `stores/mcp.ts`. */
  mcpAccess: McpAccess
}

export interface SettingsPatch {
  defaultPort?: number
  shareUsageData?: boolean
  startWithWindows?: boolean
  keepInTrayOnClose?: boolean
  notifyOnCrash?: boolean
  autoWriteHosts?: boolean
  appearance?: AppearanceSettings
  decorations?: Decorations
  codeEditor?: CodeEditor
}

/** Where Rezure's own state lives on disk — read-only, shown so it can be
 *  found without digging through docs. */
export interface StoragePaths {
  wwwRoot: string
  binariesDir: string
  dropInDir: string
  dumpsDir: string
}
