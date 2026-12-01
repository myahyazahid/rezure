/** How much an AI app connected over MCP may do — mirrors
 *  `config::settings::McpAccess`. */
export type McpAccess = 'off' | 'readOnly' | 'manage' | 'full'

/** What Settings → MCP shows — mirrors `services::mcp::McpStatus`. */
export interface McpStatus {
  access: McpAccess
}

/** A destructive action an AI app asked for at the Manage level, waiting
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
