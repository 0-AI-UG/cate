import { describe, expect, it } from 'vitest'
import { connectionStatus, relativeTime } from './status'

const starts = { startsRuntime: true, version: '2.0.0' }
const paired = { startsRuntime: false, version: '2.0.0' }

describe('connection status', () => {
  it('summarizes a runtime build mismatch and preserves the complete diagnostic separately', () => {
    const error = 'The Cate runtime could not be installed: runtime tarball /tmp/download.tgz is build 2.1.0+new, not 2.1.0+old. Rebuild it with npm run runtime:tarball.'
    const status = connectionStatus({ kind: 'offline', lastSeen: null, retrying: false, error }, starts)!
    expect(status.title).toBe('Runtime builds don’t match')
    expect(status.message).not.toContain('/tmp')
    expect(status.message).not.toContain('npm')
    expect(status.details).toBe(error)
    expect(status.remedies).toEqual(['retry', 'close'])
  })
  it('says when an offline runtime was last seen', () => {
    const now = 10 * 60_000
    expect(relativeTime(now - 5 * 60_000, now)).toBe('5 minutes ago')
    expect(connectionStatus({ kind: 'offline', lastSeen: now - 2 * 3_600_000, retrying: true }, { ...paired, now })).toMatchObject({
      title: 'Offline',
      message: 'Last connected 2 hours ago.',
      remedies: ['retry', 'close'],
    })
  })

  it('keeps socket paths, errno codes and timings out of the message', () => {
    const status = connectionStatus({ kind: 'offline', lastSeen: null, retrying: true, error: 'runtime did not answer at /h/.cate/workspaces/x/runtime.sock within 10000 ms: connect ENOENT' }, starts)
    expect(status).toEqual({ title: 'Could not start', message: 'The runtime did not start.', remedies: ['retry', 'close'] })
    expect(connectionStatus({ kind: 'offline', lastSeen: null, retrying: true, error: 'u@box refused the login.' }, starts)?.message)
      .toBe('The runtime did not start: u@box refused the login.')
  })

  it('lets a network dial explain itself', () => {
    const error = 'Cate Connect is unreachable. Check your internet connection.'
    expect(connectionStatus({ kind: 'offline', lastSeen: null, retrying: true, error }, paired)).toEqual({
      title: 'Not reachable',
      message: error,
      remedies: ['retry', 'close'],
    })
  })

  it('names a folder that is gone and offers to close it', () => {
    expect(connectionStatus({ kind: 'offline', lastSeen: null, retrying: true, error: "ENOENT: no such file or directory, realpath '/p/app'" }, starts)).toMatchObject({
      title: 'Folder not found',
      remedies: ['close', 'retry'],
    })
  })

  it('offers a start only where the transport can start the runtime', () => {
    expect(connectionStatus({ kind: 'stopped' }, starts)?.remedies).toEqual(['start'])
    expect(connectionStatus({ kind: 'stopped' }, paired)?.remedies).toEqual(['retry', 'close'])
  })

  it('offers the way out of every refusal', () => {
    expect(connectionStatus({ kind: 'refused', message: 'nested', overlaps: { root: '/p', inside: true } }, starts)).toMatchObject({ title: 'p is still running', remedies: ['stopOverlapping', 'openOverlapping', 'close'] })
    // A folder containing the running one cannot open that one instead.
    expect(connectionStatus({ kind: 'refused', message: 'nested', overlaps: { root: '/p/app', inside: false } }, starts)).toMatchObject({ title: 'app is still running', remedies: ['stopOverlapping', 'close'] })
    expect(connectionStatus({ kind: 'refused', message: 'no', unpaired: true }, paired)).toMatchObject({
      message: 'Pair again with a new code.',
      remedies: ['pair', 'close'],
    })
    expect(connectionStatus({ kind: 'refused', message: 'no' }, paired)?.remedies).toEqual(['retry'])
  })

  it('updates whichever side of a mismatch is older and stays quiet when connected', () => {
    expect(connectionStatus({ kind: 'incompatible', runtimeVersion: '1.9.0' }, paired)).toMatchObject({ message: expect.stringContaining('1.9.0'), remedies: ['updateRuntime'] })
    expect(connectionStatus({ kind: 'incompatible', runtimeVersion: '9.0.0' }, paired)).toMatchObject({ message: expect.stringContaining('9.0.0'), remedies: ['updateApp'] })
    expect(connectionStatus({ kind: 'connected' }, paired)).toBeNull()
  })
})

it('only asks a compatible client to update when the core requires it', () => {
  const context = { startsRuntime: true, version: '2.0.4' }
  const older = { kind: 'connected', runtimeVersion: '2.0.3' } as const
  expect(connectionStatus(older, context)).toBeNull()
  expect(connectionStatus(older, { ...context, requiredUpdate: { update: 'runtime', runtimeVersion: '2.0.3', appVersion: '2.0.4' } })).toMatchObject({ remedies: ['updateRuntime'] })
  expect(connectionStatus({ kind: 'connected', runtimeVersion: '2.0.5' }, context)).toBeNull()
})
