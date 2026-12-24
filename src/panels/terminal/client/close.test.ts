import { expect, it, vi } from 'vitest'
import { RpcError } from '@kernel/rpc/contract'
import type { CloseContext } from '@client/host'
import type { TerminalSnapshot } from '../contract'
import { installMockClientUi } from '../../../test/clientUi'
import { terminalWork } from './close'

const context = { workspaceId: 'ws', record: { id: 't', type: 'terminal', title: 'Terminal 1', fields: {} } } as unknown as CloseContext

it('asks with the program the session names; closing drops it', async () => {
  const ui = installMockClientUi({ confirmCloseTerminal: vi.fn(async (): Promise<'close' | 'cancel'> => 'close') })
  expect(await terminalWork.ask(context, new RpcError('dirty', 'vim is running', { processName: 'vim' }))).toBe('discard')
  expect(ui.confirmCloseTerminal).toHaveBeenLastCalledWith({ processName: 'vim', panelTitle: 'Terminal 1' })
  ui.confirmCloseTerminal.mockResolvedValue('cancel')
  expect(await terminalWork.ask(context, new RpcError('dirty', 'busy', { processName: null }))).toBe('cancel')
  expect(ui.confirmCloseTerminal).toHaveBeenLastCalledWith({ processName: null, panelTitle: 'Terminal 1' })
})

it('reads a running program off the snapshot of an earlier runtime', () => {
  const snapshot = (activity: unknown, status = 'running') => ({ status, activity }) as TerminalSnapshot
  expect(terminalWork.blockerIn!(snapshot({ type: 'running', processName: 'vim' }))).toMatchObject({ code: 'dirty', data: { processName: 'vim' } })
  expect(terminalWork.blockerIn!(snapshot({ type: 'idle' }))).toBeNull()
  expect(terminalWork.blockerIn!(snapshot({ type: 'running', processName: 'vim' }, 'exited'))).toBeNull()
})
