import { describe, expect, it } from 'vitest'
import type { ConnectionState } from '@client/connections'
import { RECONNECT_GRACE_MS, isReconnecting, placementChangesAt, workspaceReachable } from './placement'

const now = 1_000_000
const live = { live: true, state: { kind: 'connected' as const } }
const away = (state: ConnectionState | null) => ({ live: false, state })

describe('workspaceReachable', () => {
  it('reaches every workspace of a connected machine, running or not', () => {
    expect(workspaceReachable(true, null, live, now)).toBe(true)
    expect(workspaceReachable(false, null, live, now)).toBe(true)
    expect(workspaceReachable(false, { kind: 'stopped' }, live, now)).toBe(true)
    expect(workspaceReachable(false, { kind: 'refused', message: 'no' }, live, now)).toBe(true)
  })

  it('does not reach one once its machine is out of reach', () => {
    const offline = { kind: 'offline' as const, lastSeen: now - RECONNECT_GRACE_MS, retrying: true }
    expect(workspaceReachable(false, null, away(offline), now)).toBe(false)
    expect(workspaceReachable(false, offline, away(offline), now)).toBe(false)
    expect(workspaceReachable(false, null, away({ kind: 'stopped' }), now)).toBe(false)
    expect(workspaceReachable(false, null, away(null), now)).toBe(false)
  })

  it('moves nothing while its machine connects or a dropped connection may return', () => {
    const dropped = { kind: 'offline' as const, lastSeen: now - 1000, retrying: true }
    expect(workspaceReachable(false, null, away({ kind: 'connecting' }), now)).toBe(true)
    expect(workspaceReachable(false, null, away(dropped), now)).toBe(true)
    expect(workspaceReachable(false, dropped, away(null), now)).toBe(true)
    expect(isReconnecting(dropped, now)).toBe(true)
    const later = now - 1000 + RECONNECT_GRACE_MS
    expect(placementChangesAt(dropped, now)).toBe(later)
    expect(workspaceReachable(false, dropped, away(dropped), later)).toBe(false)
    expect(isReconnecting(dropped, later)).toBe(false)
    expect(placementChangesAt(dropped, later)).toBeNull()
  })
})
