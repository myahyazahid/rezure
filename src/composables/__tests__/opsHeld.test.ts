// Run with `npm run test:unit`. Node runs this file as is (type stripping),
// which is why it only imports `opsHeld.ts`: that module has no runtime
// imports of its own.
import { describe, it } from 'node:test'
import assert from 'node:assert/strict'

import { applyHeld, serviceIdOf } from '../opsHeld.ts'
import type { OpsHeld, ServiceBusy, ServiceInfo } from '../../types/service.ts'

const restarting: ServiceBusy = {
  operation: 'restart',
  actor: { kind: 'mcp', client: 'Claude Code' },
  since: 1_700_000_000_000,
  description: 'being restarted by Claude Code, over MCP',
}

function row(id: string): ServiceInfo {
  // Only `id` and `busy` matter here.
  return { id, busy: null } as unknown as ServiceInfo
}

describe('serviceIdOf', () => {
  it("reads a service's lifecycle key", () => {
    assert.equal(serviceIdOf('service:mysql'), 'mysql')
    assert.equal(serviceIdOf('service:dev-shop'), 'dev-shop')
  })

  it('is null for any other key', () => {
    assert.equal(serviceIdOf('localdb'), null)
    assert.equal(serviceIdOf('install:php@8.4.1'), null)
    assert.equal(serviceIdOf('service:'), null)
  })
})

describe('applyHeld', () => {
  it('shows who took the service, then clears it on release', () => {
    const rows = [row('nginx'), row('mysql')]

    const taken: OpsHeld = { key: 'service:mysql', holder: restarting }
    assert.equal(applyHeld(rows, taken), true)
    assert.deepEqual(rows[1].busy, restarting)
    assert.equal(rows[0].busy, null)

    assert.equal(applyHeld(rows, { key: 'service:mysql', holder: null }), true)
    assert.equal(rows[1].busy, null)
  })

  it('leaves the rows alone for a key that is no service, or one not listed', () => {
    const rows = [row('sqlserver')]

    assert.equal(applyHeld(rows, { key: 'localdb', holder: restarting }), false)
    assert.equal(applyHeld(rows, { key: 'service:mailpit', holder: restarting }), false)
    assert.equal(rows[0].busy, null)
  })
})
