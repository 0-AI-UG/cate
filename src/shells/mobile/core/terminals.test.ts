import { afterEach, describe, expect, it, vi } from 'vitest'
import { attachSessions, type ConnectionLookup } from '@client/host'
import { setWorkspaceResolver } from '@kernel/rpc/client'
import type { WorkspaceProxy } from '@kernel/rpc/contract'
import type { TerminalSnapshot } from '@panels/terminal/contract'
import { base64ToBytes } from '@workspace/files/contract'
import type { MobileBridge, MobileTerminalEvent } from '../contract'
import { createMobileTerminals } from './terminals'

const opened = vi.hoisted(() => [] as unknown[][])
vi.mock('@client/host', async (original) => ({
  ...await original<typeof import('@client/host')>(),
  openClickedLink: async (...args: unknown[]) => { opened.push(args) },
}))

const detach: Array<() => void> = []
afterEach(() => {
  for (const stop of detach.splice(0)) stop()
})

const tick = () => new Promise((r) => setTimeout(r, 0))

function fakeAttach() {
  const views: unknown[] = []
  const fits: unknown[] = []
  const shows: unknown[] = []
  const attaches: Array<{
    params: { id: string; visible?: boolean }
    emit(event: unknown): void
    bytes(chunk: Uint8Array): void
    written: string[]
    acked: number
    cancelled: boolean
  }> = []
  const process = {
    attach(params: { id: string; visible?: boolean }) {
      const events = new Set<(e: unknown) => void>()
      const byteListeners = new Set<(b: Uint8Array) => void>()
      const entry = {
        params,
        emit: (e: unknown) => { for (const l of events) l(e) },
        bytes: (b: Uint8Array) => { for (const l of byteListeners) l(b) },
        written: [] as string[],
        acked: 0,
        cancelled: false,
      }
      attaches.push(entry)
      return {
        onEvent: (l: (e: unknown) => void) => { events.add(l); return () => events.delete(l) },
        onBytes: (l: (b: Uint8Array) => void) => { byteListeners.add(l); return () => byteListeners.delete(l) },
        write: (b: Uint8Array) => { entry.written.push(new TextDecoder().decode(b)) },
        ack: (n: number) => { entry.acked += n },
        cancel: () => { entry.cancelled = true },
        done: new Promise(() => {}),
      }
    },
    view: async (params: unknown) => { views.push(params) },
    fit: async (params: unknown) => { fits.push(params) },
    show: async (params: unknown) => { shows.push(params) },
  }
  return { process, attaches, views, fits, shows }
}

function setup() {
  const { process, attaches, views, fits, shows } = fakeAttach()
  let snapshot: TerminalSnapshot | null = null
  const sessionListeners = new Set<() => void>()
  const session = {
    released: false,
    getSnapshot: () => (snapshot ? { rev: 1, snapshot } : null),
    subscribe: (l: () => void) => { sessionListeners.add(l); return () => sessionListeners.delete(l) },
    release() { this.released = true },
  }
  const connection = { runtime: { process }, subscribeSession: () => session }
  const lookup = { get: (id: string) => (id === 'ws1' ? connection : undefined), subscribe: () => () => {} } as unknown as ConnectionLookup
  detach.push(
    attachSessions(lookup),
    setWorkspaceResolver((id) => (id === 'ws1' ? connection.runtime as unknown as WorkspaceProxy : null)),
  )
  const events: MobileTerminalEvent[] = []
  const bridge = (async (method: string, params: MobileTerminalEvent) => {
    if (method === 'terminal.event') events.push(params)
    return null
  }) as MobileBridge
  const setSnapshot = (next: Partial<TerminalSnapshot>) => {
    snapshot = { ptyId: null, status: 'running', title: 'zsh', cwd: null, activity: { type: 'idle' }, exitCode: null, error: null, ...next }
    for (const l of sessionListeners) l()
  }
  const terminals = createMobileTerminals(bridge)
  // Each test's terminal stops following before the next test's connections.
  detach.unshift(() => terminals.get('v')?.close())
  return { terminals, attaches, views, fits, shows, events, session, setSnapshot }
}

const output = (events: MobileTerminalEvent[]) => events
  .flatMap((e) => (e.kind === 'output' ? [new TextDecoder().decode(base64ToBytes(e.data))] : e.kind === 'reset' ? ['<reset>'] : []))
  .join('')

describe('mobile terminals', () => {
  it('streams the panel PTY to the app and sends its keystrokes back', async () => {
    const t = setup()
    t.setSnapshot({ ptyId: 'pty-1' })
    t.terminals.open({ terminalId: 'v', workspaceId: 'ws1', panelId: 'p1' })
    expect(t.attaches.map((a) => a.params.id)).toEqual(['pty-1'])

    t.attaches[0].emit({ kind: 'screen', viewer: 'v1', data: 'prompt$ ', cols: 40, rows: 20, holder: null, mine: false })
    t.attaches[0].bytes(new TextEncoder().encode('ls\r\n'))
    await tick()
    expect(output(t.events)).toBe('<reset>prompt$ ls\r\n')
    // Live output is acknowledged once the app took it.
    expect(t.attaches[0].acked).toBe(4)

    t.terminals.get('v')!.input('pwd\r')
    expect(t.attaches[0].written).toEqual(['pwd\r'])
  })

  it('gives the app the PTY grid before the screen, and every change', async () => {
    const t = setup()
    t.setSnapshot({ ptyId: 'pty-1' })
    t.terminals.open({ terminalId: 'v', workspaceId: 'ws1', panelId: 'p1' })
    t.attaches[0].emit({ kind: 'screen', viewer: 'v1', data: 'x', cols: 120, rows: 40, holder: null, mine: false })
    t.attaches[0].emit({ kind: 'size', cols: 45, rows: 30, holder: null, mine: false })
    await tick()
    expect(t.events.filter((e) => e.kind !== 'state').map((e) => e.kind === 'size' ? [e.cols, e.rows] : e.kind))
      .toEqual([[120, 40], 'reset', 'output', [45, 30]])
  })

  it('asks for the grid that fits it, and while another screen holds the PTY says so and types nothing', async () => {
    const t = setup()
    t.setSnapshot({ ptyId: 'pty-1' })
    t.terminals.open({ terminalId: 'v', workspaceId: 'ws1', panelId: 'p1' })
    const view = t.terminals.get('v')!
    view.fit(45, 70)
    t.attaches[0].emit({ kind: 'screen', viewer: 'v1', data: '', cols: 120, rows: 40, holder: { name: 'Laptop', kind: 'computer' }, mine: false })
    await tick()
    expect(t.fits).toEqual([])
    expect(t.events).toContainEqual({ terminalId: 'v', kind: 'held', by: { name: 'Laptop', kind: 'computer' } })
    view.input('x')
    view.take()
    expect(t.fits).toEqual([{ id: 'pty-1', viewer: 'v1', cols: 45, rows: 70, take: true }])
    t.attaches[0].emit({ kind: 'size', cols: 45, rows: 70, holder: null, mine: true })
    await tick()
    expect(t.events.filter((e) => e.kind === 'held').at(-1)).toEqual({ terminalId: 'v', kind: 'held', by: null })
  })

  it('lets nothing of a terminal show until its size is known, and says it is in use elsewhere before that', async () => {
    const t = setup()
    const told = () => t.events.splice(0).flatMap((e) => e.kind === 'settled' ? [e.settled ? 'settled' : 'unsettled'] : e.kind === 'held' ? [e.by ? `held by ${e.by.name}` : 'free'] : [])
    t.setSnapshot({ ptyId: 'pty-1' })
    t.terminals.open({ terminalId: 'v', workspaceId: 'ws1', panelId: 'p1' })
    const view = t.terminals.get('v')!
    // Its screen comes before the view knows which grid fits it.
    t.attaches[0].emit({ kind: 'screen', viewer: 'v1', data: '', cols: 120, rows: 40, holder: { name: 'Laptop', kind: 'computer' }, mine: false })
    expect(told()).toEqual([])
    view.fit(45, 70)
    expect(told()).toEqual(['held by Laptop', 'settled'])
    // The laptop lets go: hidden until the PTY has this view's grid.
    t.attaches[0].emit({ kind: 'size', cols: 120, rows: 40, holder: null, mine: false })
    expect(told()).toEqual(['unsettled', 'free'])
    t.attaches[0].emit({ kind: 'size', cols: 45, rows: 70, holder: null, mine: true })
    expect(told()).toEqual(['settled'])
    // A restart waits again; one that could not start has nothing to wait for.
    t.setSnapshot({ ptyId: null, status: 'starting' })
    expect(told()).toEqual(['unsettled'])
    t.setSnapshot({ ptyId: null, status: 'failed' })
    expect(told()).toEqual(['settled'])
  })

  it('tells the PTY when the person stops looking', async () => {
    const t = setup()
    t.setSnapshot({ ptyId: 'pty-1' })
    t.terminals.open({ terminalId: 'v', workspaceId: 'ws1', panelId: 'p1' })
    t.attaches[0].emit({ kind: 'screen', viewer: 'v1', data: '', cols: 120, rows: 40, holder: null, mine: false })
    t.terminals.get('v')!.show(false)
    expect(t.shows).toEqual([{ id: 'pty-1', viewer: 'v1', shown: false }])
  })

  it('follows the panel to a new PTY and reports its state', async () => {
    const t = setup()
    t.setSnapshot({ ptyId: 'pty-1' })
    t.terminals.open({ terminalId: 'v', workspaceId: 'ws1', panelId: 'p1' })
    t.setSnapshot({ ptyId: 'pty-1', status: 'exited', exitCode: 1 })
    t.setSnapshot({ ptyId: 'pty-2', status: 'running' })
    await tick()
    expect(t.attaches.map((a) => [a.params.id, a.cancelled])).toEqual([['pty-1', true], ['pty-2', false]])
    expect(t.events.filter((e) => e.kind === 'state')).toEqual([
      { terminalId: 'v', kind: 'state', status: 'running', text: null },
      { terminalId: 'v', kind: 'state', status: 'exited', text: 'The process exited with code 1.' },
      { terminalId: 'v', kind: 'state', status: 'running', text: null },
    ])
  })

  it('detaches and releases the session on close', () => {
    const t = setup()
    t.setSnapshot({ ptyId: 'pty-1' })
    t.terminals.open({ terminalId: 'v', workspaceId: 'ws1', panelId: 'p1' })
    t.terminals.get('v')!.close()
    expect(t.attaches[0].cancelled).toBe(true)
    expect(t.session.released).toBe(true)
    expect(t.terminals.get('v')).toBeUndefined()
  })

  it('opens a tapped link as a clicked link, from the panel', () => {
    const t = setup()
    t.terminals.open({ terminalId: 'v', workspaceId: 'ws1', panelId: 'p1' })
    opened.length = 0
    t.terminals.get('v')!.openLink('file:///repo/a.ts:3')
    t.terminals.get('v')!.openLink('https://example.com')
    t.terminals.get('v')!.openLink('vscode://x')
    expect(opened).toEqual([
      ['ws1', { kind: 'file', path: '/repo/a.ts', line: 3 }, { from: 'p1' }],
      ['ws1', { kind: 'url', url: 'https://example.com' }, { from: 'p1' }],
    ])
  })
})
