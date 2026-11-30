// Run with `npm run test:unit`. Node runs this file as is (type stripping),
// which is why it only imports `activitySync.ts`: that module has no runtime
// imports of its own.
import { describe, it } from 'node:test'
import assert from 'node:assert/strict'

import {
  createRefetchScheduler,
  REFETCH_DELAY_MS,
  type Refetch,
  type Timers,
} from '../activitySync.ts'
import type { Actor, ActivityDomain, ActivityEntry } from '../../types/activity.ts'

/** Timers that only fire when told to. */
function manualTimers() {
  const scheduled: { run: () => void; ms: number }[] = []
  const timers: Timers = {
    set(run, ms) {
      const entry = { run, ms }
      scheduled.push(entry)
      return entry
    },
    clear(handle) {
      const index = scheduled.indexOf(handle as (typeof scheduled)[number])
      if (index !== -1) scheduled.splice(index, 1)
    },
  }
  return {
    timers,
    scheduled,
    fire() {
      for (const { run } of scheduled.splice(0)) run()
    },
  }
}

function counter() {
  let calls = 0
  const refetch: Refetch = () => {
    calls += 1
  }
  return { refetch, calls: () => calls }
}

let seq = 0
function entry(actor: Actor, domain: ActivityDomain, action = 'restart'): ActivityEntry {
  seq += 1
  return {
    seq,
    at: seq,
    actor,
    domain,
    action,
    target: 'php',
    outcome: { status: 'done' },
    detail: null,
  }
}

const SUPERVISOR: Actor = { kind: 'supervisor' }
const UI: Actor = { kind: 'ui' }

describe('activity refetch scheduler', () => {
  it("refetches the php store for the supervisor's change, after the delay", () => {
    const { timers, scheduled, fire } = manualTimers()
    const php = counter()
    const scheduler = createRefetchScheduler({ php: [php.refetch] }, { timers })

    scheduler.receive(entry(SUPERVISOR, 'php'))

    assert.equal(php.calls(), 0, 'nothing runs before the window closes')
    assert.equal(scheduled[0]?.ms, REFETCH_DELAY_MS)
    fire()
    assert.equal(php.calls(), 1)
  })

  it("leaves the user's own change alone: the page already refetched", () => {
    const { timers, scheduled, fire } = manualTimers()
    const php = counter()
    const scheduler = createRefetchScheduler({ php: [php.refetch] }, { timers })

    scheduler.receive(entry(UI, 'php'))
    fire()

    assert.equal(scheduled.length, 0)
    assert.equal(php.calls(), 0)
  })

  it('counts startup and an AI app over MCP as someone else', () => {
    const { timers, fire } = manualTimers()
    const services = counter()
    const scheduler = createRefetchScheduler({ services: [services.refetch] }, { timers })

    scheduler.receive(entry({ kind: 'startup' }, 'services', 'start'))
    fire()
    scheduler.receive(entry({ kind: 'mcp', client: 'Claude' }, 'services', 'stop'))
    fire()

    assert.equal(services.calls(), 2)
  })

  it('merges a burst into one refetch per store, even across domains', () => {
    const { timers, scheduled, fire } = manualTimers()
    const services = counter()
    const profiles = counter()
    const scheduler = createRefetchScheduler(
      { services: [services.refetch], localDb: [services.refetch], dbProfiles: [profiles.refetch] },
      { timers },
    )

    // A profile switch: stop, select, start - and a LocalDB change on top.
    scheduler.receive(entry(SUPERVISOR, 'services', 'stop'))
    scheduler.receive(entry(SUPERVISOR, 'dbProfiles', 'switch'))
    scheduler.receive(entry(SUPERVISOR, 'services', 'start'))
    scheduler.receive(entry(SUPERVISOR, 'localDb', 'recreate'))

    assert.equal(scheduled.length, 1, 'one window, not one timer per entry')
    fire()
    assert.equal(services.calls(), 1)
    assert.equal(profiles.calls(), 1)
  })

  it('opens a new window for a change after the last one ran', () => {
    const { timers, fire } = manualTimers()
    const php = counter()
    const scheduler = createRefetchScheduler({ php: [php.refetch] }, { timers })

    scheduler.receive(entry(SUPERVISOR, 'php'))
    fire()
    scheduler.receive(entry(SUPERVISOR, 'php'))
    fire()

    assert.equal(php.calls(), 2)
  })

  it('touch refetches a domain without an entry (service://changed)', () => {
    const { timers, fire } = manualTimers()
    const services = counter()
    const scheduler = createRefetchScheduler({ services: [services.refetch] }, { timers })

    scheduler.touch('services')
    fire()

    assert.equal(services.calls(), 1)
  })

  it('ignores a domain nothing is listed for', () => {
    const { timers, scheduled } = manualTimers()
    const scheduler = createRefetchScheduler({}, { timers })

    scheduler.receive(entry(SUPERVISOR, 'share'))

    assert.equal(scheduled.length, 0)
  })

  it('keeps going when one refetch fails, and reports it', async () => {
    const { timers, fire } = manualTimers()
    const errors: unknown[] = []
    const after = counter()
    const scheduler = createRefetchScheduler(
      {
        php: [
          () => {
            throw new Error('thrown')
          },
          () => Promise.reject(new Error('rejected')),
          after.refetch,
        ],
      },
      { timers, onError: (error) => errors.push(error) },
    )

    scheduler.receive(entry(SUPERVISOR, 'php'))
    fire()
    await new Promise((resolve) => setImmediate(resolve))

    assert.equal(after.calls(), 1)
    assert.deepEqual(
      errors.map((error) => (error as Error).message),
      ['thrown', 'rejected'],
    )
  })

  it('flush runs now and dispose drops what was waiting', () => {
    const { timers, scheduled } = manualTimers()
    const php = counter()
    const scheduler = createRefetchScheduler({ php: [php.refetch] }, { timers })

    scheduler.receive(entry(SUPERVISOR, 'php'))
    scheduler.flush()
    assert.equal(php.calls(), 1)
    assert.equal(scheduled.length, 0)

    scheduler.receive(entry(SUPERVISOR, 'php'))
    scheduler.dispose()
    assert.equal(scheduled.length, 0)
    assert.equal(php.calls(), 1)
  })
})
