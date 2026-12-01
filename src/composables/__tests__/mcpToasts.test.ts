// Run with `npm run test:unit`. Node runs this file as is (type stripping),
// which is why it only imports `mcpToasts.ts`: that module has no runtime
// imports of its own.
import { describe, it } from 'node:test'
import assert from 'node:assert/strict'

import {
  createToastBatcher,
  describe as describeChange,
  isAiChange,
  isWarning,
  TOAST_WINDOW_MS,
  type McpToast,
} from '../mcpToasts.ts'
import type { Timers } from '../activitySync.ts'
import type { Actor, ActivityDomain, ActivityEntry } from '../../types/activity.ts'

const claude: Actor = { kind: 'mcp', client: 'Claude Code' }
const cursor: Actor = { kind: 'mcp', client: 'Cursor' }

let seq = 0
function entry(
  actor: Actor,
  action: string,
  target: string,
  domain: ActivityDomain = 'services',
  failed?: string,
): ActivityEntry {
  seq += 1
  return {
    seq,
    at: seq,
    actor,
    domain,
    action,
    target,
    outcome: failed ? { status: 'failed', message: failed } : { status: 'done' },
    detail: null,
  }
}

/** Timers that only fire when told to. */
function manualTimers() {
  const scheduled: { run: () => void; ms: number }[] = []
  const timers: Timers = {
    set(run, ms) {
      const item = { run, ms }
      scheduled.push(item)
      return item
    },
    clear(handle) {
      const index = scheduled.indexOf(handle as (typeof scheduled)[number])
      if (index !== -1) scheduled.splice(index, 1)
    },
  }
  return {
    timers,
    scheduled,
    fireAll() {
      for (const item of scheduled.splice(0)) item.run()
    },
  }
}

function batcher() {
  const shown: McpToast[] = []
  const clock = manualTimers()
  const toasts = createToastBatcher((toast) => shown.push(toast), { timers: clock.timers })
  return { shown, clock, toasts }
}

describe('mcp toasts', () => {
  it('shows nothing for the user, the supervisor or startup', () => {
    const { shown, clock, toasts } = batcher()
    for (const actor of [{ kind: 'ui' }, { kind: 'supervisor' }, { kind: 'startup' }] as Actor[]) {
      const change = entry(actor, 'restart', 'mysql')
      assert.equal(isAiChange(change), false)
      toasts.receive(change)
    }
    assert.equal(clock.scheduled.length, 0)
    clock.fireAll()
    assert.deepEqual(shown, [])
  })

  it('words a single change with the app name', () => {
    const { shown, clock, toasts } = batcher()
    toasts.receive(entry(claude, 'restart', 'mysql'))
    assert.equal(clock.scheduled[0]!.ms, TOAST_WINDOW_MS)
    clock.fireAll()
    assert.equal(shown.length, 1)
    assert.equal(shown[0]!.message, 'Claude Code restarted mysql')
    assert.deepEqual(shown[0]!.lines, [])
    assert.equal(shown[0]!.warning, false)
  })

  it('merges a burst from one app into one toast, apps apart', () => {
    const { shown, clock, toasts } = batcher()
    toasts.receive(entry(claude, 'stop', 'nginx'))
    toasts.receive(entry(cursor, 'start', 'php'))
    toasts.receive(entry(claude, 'install', 'php 8.4.1', 'php'))
    toasts.receive(entry(claude, 'start', 'nginx'))
    toasts.receive(entry(claude, 'start', 'mysql', 'services', 'port 3306 is in use'))
    clock.fireAll()

    assert.equal(shown.length, 2)
    const fromClaude = shown.find((toast) => toast.client === 'Claude Code')!
    assert.equal(fromClaude.message, 'Claude Code did 4 things (some failed)')
    assert.equal(fromClaude.lines.length, 4)
    assert.equal(fromClaude.lines[3], 'tried: started mysql - failed (port 3306 is in use)')
    assert.equal(fromClaude.failed, true)
    assert.equal(shown.find((toast) => toast.client === 'Cursor')!.message, 'Cursor started php')
  })

  it('warns for destructive changes and sharing', () => {
    assert.equal(isWarning(entry(claude, 'drop', 'shop_dev', 'databases')), true)
    assert.equal(isWarning(entry(claude, 'delete', 'shop', 'projects')), true)
    assert.equal(isWarning(entry(claude, 'force_stop', 'mariadb')), true)
    assert.equal(isWarning(entry(claude, 'switch', 'sqllocaldb-2019', 'localDb')), true)
    assert.equal(isWarning(entry(claude, 'start', 'shop', 'share')), true)
    assert.equal(isWarning(entry(claude, 'stop', 'shop', 'share')), false)
    assert.equal(isWarning(entry(claude, 'restart', 'nginx')), false)
    assert.equal(describeChange(entry(claude, 'start', 'shop', 'share')), 'shared shop')

    const { shown, clock, toasts } = batcher()
    toasts.receive(entry(claude, 'restart', 'nginx'))
    toasts.receive(entry(claude, 'drop', 'shop_dev', 'databases'))
    clock.fireAll()
    assert.equal(shown[0]!.warning, true)
  })

  it('a new window opens after a toast, and dispose drops what waits', () => {
    const { shown, clock, toasts } = batcher()
    toasts.receive(entry(claude, 'start', 'nginx'))
    clock.fireAll()
    toasts.receive(entry(claude, 'stop', 'nginx'))
    clock.fireAll()
    assert.equal(shown.length, 2)
    assert.notEqual(shown[0]!.id, shown[1]!.id)

    toasts.receive(entry(claude, 'start', 'php'))
    toasts.dispose()
    assert.equal(clock.scheduled.length, 0)
    clock.fireAll()
    assert.equal(shown.length, 2)
  })
})
