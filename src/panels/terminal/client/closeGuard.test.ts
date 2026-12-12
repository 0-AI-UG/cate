import { expect, it, vi } from 'vitest'
import { RpcError } from '@kernel/rpc/contract'
import type { SessionHandle } from '@client/connections'
import type { PanelRecord } from '@workspace/document/contract'
import { installMockClientUi } from '../../../test/clientUi'
import { terminalCloseGuard } from './closeGuard'

const record = { id: 't', type: 'terminal', title: 'Terminal 1', fields: {} } as PanelRecord

function sessionAnswering(answer: () => unknown): SessionHandle {
  return { send: vi.fn(async () => answer()) } as unknown as SessionHandle
}

it('closes without asking when the session has nothing to lose', async () => {
  const ui = installMockClientUi({ confirmCloseTerminal: vi.fn(async () => 'cancel' as const) })
  const session = sessionAnswering(() => undefined)
  await expect(terminalCloseGuard({ workspaceId: 'ws', record, session, closing: new Set(['t']) })).resolves.toBe(true)
  expect(session.send).toHaveBeenCalledWith({ kind: 'prepareClose', closing: ['t'] })
  expect(ui.confirmCloseTerminal).not.toHaveBeenCalled()
})

it('asks with the program the session names and discards on close', async () => {
  const ui = installMockClientUi({ confirmCloseTerminal: vi.fn(async () => 'close' as const) })
  const session = sessionAnswering(() => { throw new RpcError('dirty', 'vim is running', { processName: 'vim' }) })
  await expect(terminalCloseGuard({ workspaceId: 'ws', record, session, closing: new Set(['t']) })).resolves.toBe('discard')
  expect(ui.confirmCloseTerminal).toHaveBeenCalledWith({ processName: 'vim', panelTitle: 'Terminal 1' })
})

it('keeps the terminal when the person cancels', async () => {
  installMockClientUi({ confirmCloseTerminal: vi.fn(async () => 'cancel' as const) })
  const session = sessionAnswering(() => { throw new RpcError('dirty', 'busy', { processName: null }) })
  await expect(terminalCloseGuard({ workspaceId: 'ws', record, session, closing: new Set(['t']) })).resolves.toBe(false)
})

/** A session of an earlier runtime: it does not know `prepareClose`. */
function earlierSession(activity: unknown): SessionHandle {
  return {
    ...sessionAnswering(() => { throw new RpcError('rejected', 'terminal has no op "prepareClose"') }),
    getSnapshot: () => ({ rev: 1, snapshot: { status: 'running', activity } }),
  } as unknown as SessionHandle
}

it('closes an idle terminal of an earlier runtime without asking', async () => {
  const ui = installMockClientUi({ confirmCloseTerminal: vi.fn(async () => 'cancel' as const) })
  const session = earlierSession({ type: 'idle' })
  await expect(terminalCloseGuard({ workspaceId: 'ws', record, session, closing: new Set(['t']) })).resolves.toBe(true)
  expect(ui.confirmCloseTerminal).not.toHaveBeenCalled()
})

it('asks about the running program of an earlier runtime', async () => {
  const ui = installMockClientUi({ confirmCloseTerminal: vi.fn(async () => 'close' as const) })
  const session = earlierSession({ type: 'running', processName: 'vim' })
  await expect(terminalCloseGuard({ workspaceId: 'ws', record, session, closing: new Set(['t']) })).resolves.toBe('discard')
  expect(ui.confirmCloseTerminal).toHaveBeenCalledWith({ processName: 'vim', panelTitle: 'Terminal 1' })
})

it('waits for the first snapshot of an earlier runtime', async () => {
  installMockClientUi({ confirmCloseTerminal: vi.fn(async () => 'cancel' as const) })
  const ready = earlierSession({ type: 'running', processName: 'vim' })
  let current: ReturnType<SessionHandle['getSnapshot']> = null
  const session = {
    ...ready,
    getSnapshot: () => current,
    subscribe: (listener: () => void) => {
      const timer = setTimeout(() => { current = ready.getSnapshot(); listener() }, 5)
      return () => clearTimeout(timer)
    },
  } as unknown as SessionHandle
  await expect(terminalCloseGuard({ workspaceId: 'ws', record, session, closing: new Set(['t']) })).resolves.toBe(false)
})
