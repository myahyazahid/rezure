/** How much an AI app connected over MCP may do — mirrors
 *  `config::settings::McpAccess`. */
export type McpAccess = 'off' | 'readOnly' | 'manage' | 'full'

/** What Settings → MCP shows — mirrors `services::mcp::McpStatus`. */
export interface McpStatus {
  access: McpAccess
}
