import { describe, expect, it } from 'vitest'
import type { ConnectionState } from '@client/connections'
import { RECONNECT_GRACE_MS, isReconnecting, placementChangesAt, workspacePlacement } from './placement'

const now = 1_000_000
const live = { live: true, state: { kind: 'connected' as const } }

describe('workspacePlacement', () => {
  it('runs while it is open on its machine, whoever opened it', () => {
    expect(workspacePlacement(true, null, live, now)).toBe('running')
    expect(workspacePlacement(true, { kind: 'refused', message: 'no' }, live, now)).toBe('running')
  })

  it('keeps connected, connecting and closing workspaces running', () => {
    expect(workspacePlacement(false, { kind: 'connected' }, live, now)).toBe('running')
    expect(workspacePlacement(false, { kind: 'connecting' }, live, now)).toBe('running')
    expect(workspacePlacement(false, { kind: 'closed' }, live, now)).toBe('running')
  })

  it('counts a workspace without a connection as not open', () => {
    expect(workspacePlacement(false, null, live, now)).toBe('notOpen')
  })

  it('counts one that never connected as not open', () => {
    expect(workspacePlacement(false, { kind: 'offline', lastSeen: null, retrying: true }, live, now)).toBe('notOpen')
  })

  it('keeps a dropped connection running for the grace, then not open', () => {
    const dropped = { kind: 'offline' as const, lastSeen: now - 1000, retrying: true }
    expect(workspacePlacement(false, dropped, live, now)).toBe('running')
    expect(isReconnecting(dropped, now)).toBe(true)
    expect(placementChangesAt(dropped, now)).toBe(now - 1000 + RECONNECT_GRACE_MS)
    const later = now - 1000 + RECONNECT_GRACE_MS
    expect(workspacePlacement(false, dropped, live, later)).toBe('notOpen')
    expect(isReconnecting(dropped, later)).toBe(false)
    expect(placementChangesAt(dropped, later)).toBeNull()
  })

  it('counts stopped, refused and incompatible runtimes as not open', () => {
    expect(workspacePlacement(false, { kind: 'stopped' }, live, now)).toBe('notOpen')
    expect(workspacePlacement(false, { kind: 'refused', message: 'no' }, live, now)).toBe('notOpen')
    expect(workspacePlacement(false, { kind: 'incompatible', runtimeVersion: '1.0.0' }, live, now)).toBe('notOpen')
  })

  it('does not know about a workspace once its machine is out of reach', () => {
    const away = (state: ConnectionState | null) => ({ live: false, state })
    const offline = { kind: 'offline' as const, lastSeen: now - RECONNECT_GRACE_MS, retrying: true }
    expect(workspacePlacement(false, null, away(offline), now)).toBe('unknown')
    expect(workspacePlacement(false, offline, away(offline), now)).toBe('unknown')
    expect(workspacePlacement(false, null, away({ kind: 'stopped' }), now)).toBe('unknown')
    expect(workspacePlacement(false, null, away(null), now)).toBe('unknown')
  })

  it('moves nothing while its machine connects or a dropped connection may return', () => {
    const away = (state: ConnectionState) => ({ live: false, state })
    expect(workspacePlacement(false, null, away({ kind: 'connecting' }), now)).toBe('notOpen')
    expect(workspacePlacement(false, null, away({ kind: 'connected' }), now)).toBe('notOpen')
    expect(workspacePlacement(false, null, away({ kind: 'offline', lastSeen: now - 1000, retrying: true }), now)).toBe('notOpen')
  })
})
