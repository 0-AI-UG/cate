// Terminal views in the app (`terminal.*` in the core API). Each follows its
// panel's session for the live PTY and binds to it with `bindTerminal`, the
// binding the desktop view uses, behind an `XtermLike` whose screen is the
// app's native terminal: output goes over the bridge as `terminal.event`s,
// acknowledged once the app has drawn it. Like every view, it draws the grid
// it is told: the PTY's, or its own once the person asked to fit (which takes
// the PTY to that grid).

import type { SessionHandle } from '@client/connections'
import { followSession, openClickedLink } from '@client/host'
import { tryRuntimeFor } from '@kernel/rpc/client'
import type { TerminalSnapshot } from '@panels/terminal/contract'
import { bindTerminal, type TerminalBinding, type XtermLike } from '@services/terminal/client'
import { osc8Target } from '@services/terminal/contract'
import { bytesToBase64 } from '@workspace/files/contract'
import type { MobileBridge, MobileTerminalEvent } from '../contract'

/** The scrollback the app's terminal keeps (SwiftTerm's default): the
 *  screen it attaches with carries no more. */
const APP_SCROLLBACK = 500
type Event = MobileTerminalEvent extends infer E ? E extends unknown ? Omit<E, 'terminalId'> : never : never

interface OpenTerminal {
  input(data: string): void
  /** Takes the PTY to the grid the view holds. */
  fit(cols: number, rows: number): void
  openLink(uri: string): void
  close(): void
}

export interface MobileTerminals {
  open(params: { terminalId: string; workspaceId: string; panelId: string }): void
  get(terminalId: string): OpenTerminal | undefined
}

function stateText(snapshot: TerminalSnapshot): string | null {
  switch (snapshot.status) {
    case 'starting': return 'Starting'
    case 'running': return null
    case 'exited': return snapshot.exitCode === null ? 'The process exited.' : `The process exited with code ${snapshot.exitCode}.`
    case 'failed': return snapshot.error ?? 'The terminal could not start.'
  }
}

export function createMobileTerminals(bridge: MobileBridge): MobileTerminals {
  const open = new Map<string, OpenTerminal>()
  const encoder = new TextEncoder()

  function openTerminal(params: { terminalId: string; workspaceId: string; panelId: string }): OpenTerminal {
    const { terminalId, workspaceId, panelId } = params
    let closed = false
    const emit = (event: Event) => closed
      ? Promise.resolve(null)
      : bridge('terminal.event', { terminalId, ...event } as MobileTerminalEvent)
    const dataListeners = new Set<(data: string) => void>()
    const screen: XtermLike = {
      write(data, callback) {
        const bytes = typeof data === 'string' ? encoder.encode(data) : data
        void emit({ kind: 'output', data: bytesToBase64(bytes) }).then(() => callback?.(), () => {})
      },
      reset() { void emit({ kind: 'reset' }).catch(() => {}) },
      onData(listener) {
        dataListeners.add(listener)
        return { dispose: () => { dataListeners.delete(listener) } }
      },
    }
    // The app's terminal always has the grid it is told.
    let told = ''
    const tell = (size: { cols: number; rows: number }) => {
      const event = { kind: 'size' as const, cols: size.cols, rows: size.rows }
      const key = JSON.stringify(event)
      if (key === told) return
      told = key
      void emit(event).catch(() => {})
    }

    // The panel's session names the live PTY; a restart names a new one, and
    // a new connection a new handle.
    let session: SessionHandle<TerminalSnapshot> | null = null
    let boundTo: SessionHandle<TerminalSnapshot> | null = null
    let ptyId: string | null = null
    let binding: TerminalBinding | null = null
    let lastState = ''

    const unbind = () => {
      binding?.dispose()
      binding = null
      ptyId = null
    }
    const update = () => {
      if (session !== boundTo) {
        unbind()
        boundTo = session
      }
      const snapshot = session?.getSnapshot()?.snapshot
      const runtime = tryRuntimeFor(workspaceId)
      if (!snapshot || !runtime) return
      const state = { kind: 'state' as const, status: snapshot.status, text: stateText(snapshot) }
      const key = JSON.stringify(state)
      if (key !== lastState) {
        lastState = key
        void emit(state).catch(() => {})
      }
      if (snapshot.ptyId === ptyId) return
      unbind()
      ptyId = snapshot.ptyId
      if (!ptyId) return
      binding = bindTerminal({
        terminal: screen,
        process: runtime.process,
        id: ptyId,
        scrollback: APP_SCROLLBACK,
        onSize: tell,
      })
    }
    const unfollow = followSession<TerminalSnapshot>(workspaceId, panelId, (next) => {
      session = next
      update()
    })

    return {
      input(data) { for (const listener of [...dataListeners]) listener(data) },
      fit(cols, rows) {
        binding?.fit({ cols, rows }, true)
      },
      openLink(uri) {
        const target = osc8Target(uri)
        if (target) void openClickedLink(workspaceId, target, { from: panelId }).catch(() => {})
      },
      close() {
        if (closed) return
        closed = true
        unbind()
        unfollow()
      },
    }
  }

  return {
    open(params) {
      open.get(params.terminalId)?.close()
      const terminal = openTerminal(params)
      open.set(params.terminalId, {
        ...terminal,
        close() {
          terminal.close()
          open.delete(params.terminalId)
        },
      })
    },
    get: (terminalId) => open.get(terminalId),
  }
}
