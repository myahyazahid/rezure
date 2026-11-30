/** Who asked for a change — mirrors `services::activity::Actor`. */
export type Actor =
  | { kind: 'ui' }
  | { kind: 'supervisor' }
  | { kind: 'startup' }
  | { kind: 'mcp'; client: string }

/** What every progress event carries besides its own fields — see
 *  `services::progress::Progress::emit`. */
export interface OperationTag {
  /** Unique to one install or export, for telling two of them apart. */
  operationId: string
  /** Who started it. */
  actor: Actor
}
