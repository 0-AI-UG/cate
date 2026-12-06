import { describe, expect, it } from 'vitest'
import { RECONNECT_GRACE_MS, isReconnecting, placementChangesAt, workspacePlacement } from './placement'

const now = 1_000_000

describe('workspacePlacement', () => {
  it('keeps connected, connecting and closing workspaces with the projects', () => {
    expect(workspacePlacement({ kind: 'connected' }, now)).toBe('projects')
    expect(workspacePlacement({ kind: 'connecting' }, now)).toBe('projects')
    expect(workspacePlacement({ kind: 'closed' }, now)).toBe('projects')
  })

  it('counts a workspace without a connection as not available', () => {
    expect(workspacePlacement(null, now)).toBe('unavailable')
  })

  it('counts one that never connected as not available', () => {
    expect(workspacePlacement({ kind: 'offline', lastSeen: null, retrying: true }, now)).toBe('unavailable')
  })

  it('keeps a dropped connection in use for the grace, then not available', () => {
    const dropped = { kind: 'offline' as const, lastSeen: now - 1000, retrying: true }
    expect(workspacePlacement(dropped, now)).toBe('projects')
    expect(isReconnecting(dropped, now)).toBe(true)
    expect(placementChangesAt(dropped, now)).toBe(now - 1000 + RECONNECT_GRACE_MS)
    const later = now - 1000 + RECONNECT_GRACE_MS
    expect(workspacePlacement(dropped, later)).toBe('unavailable')
    expect(isReconnecting(dropped, later)).toBe(false)
    expect(placementChangesAt(dropped, later)).toBeNull()
  })

  it('counts stopped, refused and incompatible runtimes as not available', () => {
    expect(workspacePlacement({ kind: 'stopped' }, now)).toBe('unavailable')
    expect(workspacePlacement({ kind: 'refused', message: 'no' }, now)).toBe('unavailable')
    expect(workspacePlacement({ kind: 'incompatible', runtimeVersion: '1.0.0' }, now)).toBe('unavailable')
  })
})
