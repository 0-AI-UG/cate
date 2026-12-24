import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { attachSessions, closePanel, closePanels, registerPanelDefinitions } from '@client/host'
import { installClientUi } from '@kernel/interaction'
import { RpcError } from '@kernel/rpc/contract'
import { MAIN_WINDOW } from '@workspace/document/contract'
import { add, attachTestWorkspace, buildDocument, fakeSessions, testPanelDefinitions } from '../../../test/clientWorkspace'
import { createMobileClientUi } from './clientUi'
import { createMobileLinks } from './links'
import { installMobileCloseWork } from './close'
import type { MobileBridge } from '../contract'

const confirm = vi.fn(async () => false)
let cleanup: Array<() => void> = []

beforeEach(() => {
  confirm.mockReset().mockResolvedValue(false)
  registerPanelDefinitions(testPanelDefinitions())
  installClientUi(createMobileClientUi(confirm as MobileBridge, createMobileLinks()))
  cleanup.push(installMobileCloseWork())
})
afterEach(() => {
  for (const stop of cleanup.reverse()) stop()
  cleanup = []
})

function setup(processName: string | null) {
  const workspace = attachTestWorkspace('ws', buildDocument([
    add('canvas', { to: 'window', windowId: MAIN_WINDOW }, 'canvas', { canvasId: 'C' }),
    add('terminal', { to: 'canvas', canvasId: 'C', nodeId: 'node', stackId: 'stack', rect: { origin: { x: 0, y: 0 }, size: { width: 400, height: 300 } } }),
  ]))
  const sessions = fakeSessions()
  // The session decides: a running program refuses `prepareClose`.
  sessions.answerOps((panelId, op) => {
    if (processName && panelId === 'terminal' && (op as { kind?: string }).kind === 'prepareClose') {
      throw new RpcError('dirty', `${processName} is running`, { processName })
    }
  })
  cleanup.push(workspace.detach, attachSessions(sessions.connections))
  return { workspace, sessions }
}

it('keeps a running agent terminal on the canvas when closing is cancelled', async () => {
  const { workspace, sessions } = setup('claude')
  expect(await closePanel('ws', 'terminal')).toBe(false)
  expect(workspace.confirmed().panels.terminal).toBeDefined()
  expect(confirm).toHaveBeenCalledWith('app.confirm', expect.objectContaining({ title: 'Close terminal?', message: expect.stringContaining('claude'), confirmLabel: 'Close' }))
  expect(sessions.sent).toEqual([{ panelId: 'terminal', op: { kind: 'prepareClose', closing: ['terminal'] } }])
  expect(sessions.refs('terminal')).toBe(0)
})

it.each(['terminal', 'canvas'])('carries confirmed discard for the agent terminal when closing %s', async (panelId) => {
  const { workspace, sessions } = setup('claude')
  confirm.mockResolvedValue(true)
  const propose = vi.spyOn(workspace.document, 'propose')
  expect(await closePanel('ws', panelId)).toBe(true)
  expect(propose).toHaveBeenCalledWith({ kind: 'removePanels', ids: [panelId], discard: ['terminal'] })
  expect(workspace.confirmed().panels.terminal).toBeUndefined()
  expect(sessions.refs('terminal')).toBe(0)
})

it('closes an idle shell without asking', async () => {
  const { sessions } = setup(null)
  expect(await closePanel('ws', 'terminal')).toBe(true)
  expect(confirm).not.toHaveBeenCalled()
  expect(sessions.refs('terminal')).toBe(0)
})

it('asks about the running program when an earlier runtime does not know prepareClose', async () => {
  const { workspace, sessions } = setup(null)
  sessions.answerOps(() => { throw new RpcError('rejected', 'terminal has no op "prepareClose"') })
  sessions.publish('terminal', { status: 'running', activity: { type: 'running', processName: 'vim' } }, 'terminal')
  const propose = vi.spyOn(workspace.document, 'propose')
  expect(await closePanel('ws', 'terminal')).toBe(false)
  expect(confirm).toHaveBeenCalledWith('app.confirm', expect.objectContaining({ message: expect.stringContaining('vim') }))
  confirm.mockResolvedValue(true)
  expect(await closePanel('ws', 'terminal')).toBe(true)
  expect(propose).toHaveBeenCalledWith({ kind: 'removePanels', ids: ['terminal'], discard: ['terminal'] })
})

it('closes an idle shell of an earlier runtime without asking', async () => {
  const { sessions } = setup(null)
  sessions.answerOps(() => { throw new RpcError('rejected', 'terminal has no op "prepareClose"') })
  sessions.publish('terminal', { status: 'running', activity: { type: 'idle' } }, 'terminal')
  expect(await closePanel('ws', 'terminal')).toBe(true)
  expect(confirm).not.toHaveBeenCalled()
})

it('asks before an editor with unsaved edits closes, and names all the work a canvas would take', async () => {
  const at = (id: string) => ({ to: 'canvas' as const, canvasId: 'C', nodeId: `n-${id}`, stackId: `s-${id}`, rect: { origin: { x: 0, y: 0 }, size: { width: 400, height: 300 } } })
  const workspace = attachTestWorkspace('ws', buildDocument([
    add('canvas', { to: 'window', windowId: MAIN_WINDOW }, 'canvas', { canvasId: 'C' }),
    add('notes.md', at('e'), 'editor'), add('terminal', at('t')),
  ]))
  const sessions = fakeSessions()
  sessions.answerOps((_panelId, op) => { if ((op as { kind?: string }).kind === 'prepareClose') throw new RpcError('dirty', 'busy') })
  cleanup.push(workspace.detach, attachSessions(sessions.connections))
  expect(await closePanel('ws', 'notes.md')).toBe(false)
  expect(confirm).toHaveBeenLastCalledWith('app.confirm', expect.objectContaining({ title: 'Close without saving?', message: expect.stringContaining('notes.md') }))
  expect(await closePanels('ws', ['canvas'])).toBe(false)
  expect(confirm).toHaveBeenLastCalledWith('app.confirm', expect.objectContaining({
    title: 'Close this canvas and its 2 panels?', message: expect.stringContaining('1 editor with unsaved edits and 1 running program'),
  }))
  confirm.mockResolvedValue(true)
  expect(await closePanel('ws', 'canvas')).toBe(true)
  expect(workspace.confirmed().panels).toEqual({})
})
