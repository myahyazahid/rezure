/**
 * Who's at a service right now, from `ops://held` (TahapMCP-14 in
 * `docs/v3/rezure-app-v3.9-phases-tasks.md`) - the logic, kept free of Vue,
 * Pinia and Tauri so it can be tested on its own (`npm run test:unit`).
 *
 * The backend sends the event when someone other than the user (the
 * supervisor, startup, an AI app over MCP) takes a service's key, with who
 * and what, and again when they let go. The Services page row shows it as
 * "being restarted by Claude Code, over MCP" in the meantime. The row is
 * updated in place, without a refetch: the action's result arrives
 * afterwards as an activity entry, which `useActivity` refetches from.
 */
import type { OpsHeld, ServiceInfo } from '@/types/service'

// Keep in sync with `service_key` in src-tauri/src/services/ops_lock.rs
const SERVICE_KEY_PREFIX = 'service:'

/** The service id a lock key is for, or null for a key that isn't a
 *  service's lifecycle (`localdb`, `vhosts`, …). */
export function serviceIdOf(key: string): string | null {
  if (!key.startsWith(SERVICE_KEY_PREFIX)) return null
  const id = key.slice(SERVICE_KEY_PREFIX.length)
  return id.length ? id : null
}

/** Sets the `busy` of the row `held` is about, if there's one. Returns
 *  whether a row changed. */
export function applyHeld(rows: ServiceInfo[], held: OpsHeld): boolean {
  const id = serviceIdOf(held.key)
  if (id === null) return false
  const row = rows.find((service) => service.id === id)
  if (!row) return false
  row.busy = held.holder
  return true
}
