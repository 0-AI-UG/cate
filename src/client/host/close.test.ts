// The one close flow: what is asked, once, and what then goes to the runtime.

import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest'
import { canvasOf, MAIN_WINDOW, type DocChange } from '@workspace/document/contract'
import { RpcError } from '@kernel/rpc/contract'
import { add, attachTestWorkspace, buildDocument, fakeWork, testPanelDefinitions, type FakeWork, type TestWorkspace } from '../../test/clientWorkspace'
import { installMockClientUi } from '../../test/clientUi'
import { closeLosses, closePanel, closePanels, registerPanelClose, type CloseAnswer } from './close'
import { registerPanelDefinitions } from './definitions'

beforeAll(() => registerPanelDefinitions(testPanelDefinitions()))

const main = { windowId: MAIN_WINDOW }
const rect = { origin: { x: 0, y: 0 }, size: { width: 400, height: 300 } }
const onCanvas = (id: string, type = 'terminal') => add(id, { to: 'canvas', canvasId: 'C', nodeId: `N${id}`, stackId: `s${id}`, rect }, type)

let ws: TestWorkspace
let work: FakeWork | null = null
beforeEach(() => {
  ws = attachTestWorkspace('w', buildDocument([
    add('cv', { to: 'window', ...main }, 'canvas', { canvasId: 'C' }),
    add('t1', { to: 'window', ...main }),
    add('t2', { to: 'window', ...main }),
    add('ed', { to: 'window', ...main }, 'editor'),
    onCanvas('a'), onCanvas('b'),
  ]))
})
afterEach(() => { work?.stop(); work = null; ws.detach() })

const left = () => Object.keys(ws.confirmed().panels).sort()
const ALL = ['a', 'b', 'cv', 'ed', 't1', 't2']
function answering(answer: CloseAnswer | boolean) {
  return installMockClientUi({
    confirm: vi.fn(async () => answer !== 'cancel' && answer !== false),
    confirmCloseWork: vi.fn(async () => answer as CloseAnswer),
  })
}

describe('what is asked', () => {
  it('nothing for one panel without work', async () => {
    work = fakeWork([])
    const ui = answering(false)
    expect(await closePanel('w', 't1')).toBe(true)
    expect(left()).not.toContain('t1')
    expect(ui.confirm).not.toHaveBeenCalled()
    expect(work.sessions.sent).toEqual([{ panelId: 't1', op: { kind: 'prepareClose', closing: ['t1'] } }])
    expect(work.sessions.refs('t1')).toBe(0)
  })

  it('the question of its own type for one panel with work; cancel keeps it, discard goes with the removal', async () => {
    work = fakeWork(['t1'], 'cancel')
    const ui = answering(true)
    const propose = vi.spyOn(ws.document, 'propose')
    expect(await closePanel('w', 't1')).toBe(false)
    expect(propose).not.toHaveBeenCalled()
    work.ask = async ({ record }) => (record.id === 't1' ? 'discard' : 'cancel')
    expect(await closePanel('w', 't1')).toBe(true)
    expect(propose).toHaveBeenCalledWith({ kind: 'removePanels', ids: ['t1'], discard: ['t1'] })
    expect(ui.confirm).not.toHaveBeenCalled()
    expect(ui.confirmCloseWork).not.toHaveBeenCalled()
  })

  it('once for several panels, counting what is on a canvas among them; ids already gone do not count', async () => {
    const ui = answering(false)
    expect(await closePanels('w', ['t1', 'cv', 'gone'])).toBe(false)
    expect(ui.confirm.mock.calls).toEqual([['Close 4 panels?']])
    expect(left()).toEqual(ALL)
  })

  it('once for all the work of a canvas, however many panels have some', async () => {
    work = fakeWork(['a', 'b'])
    const ui = answering('cancel')
    expect(await closePanel('w', 'cv')).toBe(false)
    expect(left()).toEqual(ALL)
    ui.confirmCloseWork.mockResolvedValue('discard')
    const propose = vi.spyOn(ws.document, 'propose')
    expect(await closePanel('w', 'cv')).toBe(true)
    expect(ui.confirmCloseWork.mock.calls).toEqual(Array(2).fill([{ message: 'Close this canvas and its 2 panels?', detail: 'Open work: 2 busy terminals.', canSave: false }]))
    expect(ui.confirm).not.toHaveBeenCalled()
    expect(propose.mock.calls).toEqual([[{ kind: 'removePanels', ids: ['cv'], discard: ['a', 'b'] }]])
    // Each was asked with everything that closes along.
    expect(work.sessions.sent.filter(({ panelId }) => panelId === 'a').at(-1)!.op).toEqual({ kind: 'prepareClose', closing: ['cv', 'a', 'b'] })
  })

  it('a canvas always, also an empty one', async () => {
    ws.remote({ kind: 'removePanels', ids: ['a', 'b'] })
    const ui = answering(false)
    expect(await closePanel('w', 'cv')).toBe(false)
    expect(ui.confirm).toHaveBeenCalledWith('Close this canvas?')
  })

  it('with a plain question where the shell has no other', async () => {
    work = fakeWork(['t1', 't2'])
    const ui = installMockClientUi({ confirm: vi.fn(async () => true) })
    expect(await closePanels('w', ['t1', 't2'])).toBe(true)
    expect(ui.confirm).toHaveBeenCalledWith('Close 2 panels?\n\nOpen work: 2 busy terminals.')
  })
})

describe('saving', () => {
  const save = vi.fn(async () => true)
  let stopTerminals = () => {}
  beforeEach(() => {
    work = fakeWork(['ed', 't1'], 'cancel', { type: 'editor', save })
    stopTerminals = registerPanelClose('terminal', { work: { noun: { one: 'busy terminal', many: 'busy terminals' }, ask: async () => 'cancel' } })
  })
  afterEach(() => stopTerminals())

  it('saves what can be saved and drops the rest', async () => {
    save.mockResolvedValue(true)
    const ui = answering('save')
    const propose = vi.spyOn(ws.document, 'propose')
    expect(await closePanels('w', ['ed', 't1'])).toBe(true)
    expect(ui.confirmCloseWork).toHaveBeenCalledWith(expect.objectContaining({ detail: 'Open work: 1 busy editor and 1 busy terminal.', canSave: true }))
    expect(propose).toHaveBeenCalledWith({ kind: 'removePanels', ids: ['ed', 't1'], discard: ['t1'] })
  })

  it('a cancelled save keeps everything', async () => {
    save.mockResolvedValue(false)
    answering('save')
    expect(await closePanels('w', ['ed', 't1'])).toBe(false)
    expect(left()).toEqual(ALL)
  })

  it('a failed save keeps everything and says so', async () => {
    save.mockRejectedValue(new Error('disk full'))
    const ui = answering('save')
    expect(await closePanels('w', ['ed', 't1'])).toBe(false)
    expect(left()).toEqual(ALL)
    expect(ui.showError).toHaveBeenCalledWith(expect.stringMatching(/^Nothing was closed\. .*disk full/))
    expect(work!.sessions.refs('ed')).toBe(0)
  })
})

describe('panels that stay open elsewhere', () => {
  const moved: DocChange = { kind: 'placePanel', id: 'a', at: { to: 'window', ...main } }

  it('move in the same op as the removal, are not asked about, and come back with one undo', async () => {
    work = fakeWork(['a'], 'cancel')
    const ui = answering(false)
    const stop = registerPanelClose('canvas', { holds: async () => ({ panels: ['a'], changes: [moved] }) })
    expect(await closePanel('w', 'cv')).toBe(true)
    stop()
    expect(left()).toEqual(['a', 'ed', 't1', 't2'])
    expect(work.sessions.sent.map(({ panelId }) => panelId)).toEqual(['b'])
    expect(ui.confirm).not.toHaveBeenCalled()
    ws.document.undo()
    expect(left()).toEqual(ALL)
    expect(canvasOf(ws.confirmed(), 'a')).toBe('C')
  })

  it('do not move when a later answer is no', async () => {
    work = fakeWork(['t1'])
    answering('cancel')
    const propose = vi.spyOn(ws.document, 'propose')
    const stop = registerPanelClose('canvas', { holds: async () => ({ panels: ['a'], changes: [moved] }) })
    expect(await closePanels('w', ['cv', 't1'])).toBe(false)
    stop()
    expect(propose).not.toHaveBeenCalled()
    expect(canvasOf(ws.confirmed(), 'a')).toBe('C')
  })
})

describe('when it does not work', () => {
  it('work that cannot be read keeps the panel and says so', async () => {
    work = fakeWork([])
    work.sessions.answerOps(() => { throw new RpcError('timeout', 'no answer') })
    const ui = answering(true)
    expect(await closePanel('w', 't1')).toBe(false)
    expect(left()).toEqual(ALL)
    expect(ui.showError).toHaveBeenCalledWith(expect.stringContaining('Nothing was closed.'))
  })

  it('a removal the runtime refuses is told once, and another op\'s refusal is not', async () => {
    const ui = answering(true)
    ws.refuseNext('dirty')
    expect(await closePanel('w', 't1')).toBe(true)
    await vi.waitFor(() => expect(ui.showError).toHaveBeenCalledWith('Nothing was closed. refused.'))
    expect(ws.document.getSnapshot().panels.t1).toBeDefined()
    expect(await closePanel('w', 't2')).toBe(true)
    await vi.waitFor(() => expect(ws.document.pending).toEqual([]))
    ws.refuseNext('rejected')
    ws.document.propose({ kind: 'updatePanel', id: 't1', patch: { title: 'x' } })
    await vi.waitFor(() => expect(ws.document.pending).toEqual([]))
    expect(ui.showError).toHaveBeenCalledTimes(1)
  })
})

it('counts what a removal would lose for a question of someone else, asking nobody', async () => {
  work = fakeWork(['a', 't1'], 'cancel')
  const ui = answering(false)
  expect(await closeLosses('w', ['cv', 't1', 'gone'])).toEqual({ count: 4, lost: '2 busy terminals', discard: ['a', 't1'] })
  expect(await closeLosses('w', ['t2'])).toEqual({ count: 1, lost: null, discard: [] })
  expect(await closeLosses('w', [])).toEqual({ count: 0, lost: null, discard: [] })
  expect(ui.confirm).not.toHaveBeenCalled()
})
