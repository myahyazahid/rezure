export type LogLevel = 'info' | 'warn' | 'error'

export interface LogEntry {
  id: number
  time: string
  service: string
  level: LogLevel
  message: string
}

/** One line of a service's log, as `services::logs::LogLine` sends it: the
 *  payload of the `service://log` event, and each item of `log_backlog`. */
export interface LogLine {
  /** Counts up across every source — what tells a line already loaded from
   *  the backlog apart from a new one. */
  seq: number
  /** Milliseconds since the Unix epoch. */
  at: number
  /** The service's id, or a log file's id such as `nginx/error.log`. */
  source: string
  stream: 'stdout' | 'stderr' | 'file'
  /** Worked out in Rust (`services::logs::classify`). */
  level: LogLevel
  text: string
}
