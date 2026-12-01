/** Who asked for a change — mirrors `services::activity::Actor`. */
export type Actor =
  { kind: 'ui' } | { kind: 'supervisor' } | { kind: 'startup' } | { kind: 'mcp'; client: string }

/** What every progress event carries besides its own fields — see
 *  `services::progress::Progress::emit`. */
export interface OperationTag {
  /** Unique to one install or export, for telling two of them apart. */
  operationId: string
  /** Who started it. */
  actor: Actor
}

/** Which part of Rezure a change touched - mirrors `services::activity::Domain`.
 *  `useActivity` refetches the stores that show it. */
export type ActivityDomain =
  | 'services'
  | 'php'
  | 'node'
  | 'postgres'
  | 'composer'
  | 'projects'
  | 'devServers'
  | 'dbProfiles'
  | 'connections'
  | 'databases'
  | 'settings'
  | 'hosts'
  | 'share'
  | 'localDb'
  | 'support'

/** How a change went - mirrors `services::activity::Outcome`. */
export type ActivityOutcome = { status: 'done' } | { status: 'failed'; message: string }

/** One entry of the activity stream, the payload of `activity://new` -
 *  mirrors `services::activity::Entry`. */
export interface ActivityEntry {
  /** 1 for the first entry since Rezure opened, one more for each after. */
  seq: number
  /** Milliseconds since the Unix epoch. */
  at: number
  actor: Actor
  domain: ActivityDomain
  action: string
  target: string
  outcome: ActivityOutcome
  detail: string | null
}
