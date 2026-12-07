import { describe, expect, it } from 'vitest'
import { RECONNECT_GRACE_MS, isReconnecting, placementChangesAt, workspacePlacement } from './placement'

const now = 1_000_000

describe('workspacePlacement', () => {
  it('keeps connected, connecting and closing workspaces in use', () => {
    expect(workspacePlacement({ kind: 'connected' }, now)).toBe('inUse')
    expect(workspacePlacement({ kind: 'connecting' }, now)).toBe('inUse')
    expect(workspacePlacement({ kind: 'closed' }, now)).toBe('inUse')
  })

  it('counts a workspace without a connection as not open', () => {
    expect(workspacePlacement(null, now)).toBe('notOpen')
  })

  it('counts one that never connected as not open', () => {
    expect(workspacePlacement({ kind: 'offline', lastSeen: null, retrying: true }, now)).toBe('notOpen')
  })

  it('keeps a dropped connection in use for the grace, then not open', () => {
    const dropped = { kind: 'offline' as const, lastSeen: now - 1000, retrying: true }
    expect(workspacePlacement(dropped, now)).toBe('inUse')
    expect(isReconnecting(dropped, now)).toBe(true)
    expect(placementChangesAt(dropped, now)).toBe(now - 1000 + RECONNECT_GRACE_MS)
    const later = now - 1000 + RECONNECT_GRACE_MS
    expect(workspacePlacement(dropped, later)).toBe('notOpen')
    expect(isReconnecting(dropped, later)).toBe(false)
    expect(placementChangesAt(dropped, later)).toBeNull()
  })

  it('counts stopped, refused and incompatible runtimes as not open', () => {
    expect(workspacePlacement({ kind: 'stopped' }, now)).toBe('notOpen')
    expect(workspacePlacement({ kind: 'refused', message: 'no' }, now)).toBe('notOpen')
    expect(workspacePlacement({ kind: 'incompatible', runtimeVersion: '1.0.0' }, now)).toBe('notOpen')
  })
})
