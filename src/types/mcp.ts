/** How much an AI app connected over MCP may do — mirrors
 *  `config::settings::McpAccess`. */
export type McpAccess = 'off' | 'readOnly' | 'manage' | 'full'

/** An AI app connected right now — mirrors `services::mcp::sessions::SessionInfo`. */
export interface McpSession {
  id: string
  /** The app's name, once it has said it. */
  client: string | null
  /** When it connected, in ms since the epoch. */
  since: number
}

/** The bridge AI apps launch — mirrors `services::mcp::Bridge`. */
export interface McpBridge {
  path: string
  exists: boolean
}

/** The pipe AI apps connect through — mirrors `services::mcp::pipe::PipeStatus`. */
export interface McpPipeStatus {
  /** AI apps can connect right now. */
  open: boolean
  /** Why it isn't open although MCP is on, in words for the user. */
  error: string | null
  /** When that happened, in ms since the epoch. */
  failedAt: number | null
}

/** What the MCP page shows — mirrors `services::mcp::McpStatus`. */
export interface McpStatus {
  access: McpAccess
  sessions: McpSession[]
  bridge: McpBridge
  pipe: McpPipeStatus
}

/** One AI app's config to paste — mirrors `services::mcp::ConfigSnippet`. */
export interface McpConfigSnippet {
  id:
    | 'claude-desktop'
    | 'claude-code'
    | 'codex'
    | 'cursor'
    | 'vscode'
    | 'windsurf'
    | 'antigravity'
    | 'gemini-cli'
    | 'hermes'
    | 'other'
  app: string
  /** Where it goes, in words. */
  target: string
  language: 'json' | 'toml' | 'yaml' | 'shell'
  text: string
  /** The app's own icon as a `data:` URL, when it's installed here. */
  icon: string | null
}

/** One recorded tool call — mirrors `db::mcp_calls::McpCall`. */
export interface McpCall {
  id: number
  at: number
  client: string
  session: string
  tool: string
  /** The arguments, as redacted JSON. */
  args: string
  approval: 'not_needed' | 'approved' | 'denied' | 'timed_out'
  outcome: 'ok' | 'error'
  message: string | null
  durationMs: number
}

/** A destructive action an AI app asked for at the Auto (safe) level, waiting
 *  on the user's answer in Rezure's dialog — mirrors
 *  `services::mcp::approval::Request`. */
export interface McpApprovalRequest {
  id: string
  /** The AI app asking, as it named itself. */
  client: string
  tool: string
  /** What would happen: "Drop database shop_dev". */
  action: string
  /** What it costs, read from the real state: "124 MB in 38 tables". */
  impact: string | null
  /** When it stops waiting (and counts as a no), in ms since the epoch. */
  expiresAt: number
}

/** Sent once a question is settled — answered, or out of time. */
export interface McpApprovalSettled {
  id: string
  outcome: 'allowed' | 'denied' | 'timed_out'
}
