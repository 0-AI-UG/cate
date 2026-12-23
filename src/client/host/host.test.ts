import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest'
import { MAIN_WINDOW, placementOf } from '@workspace/document/contract'
import { add, attachTestWorkspace, buildDocument, testPanelDefinitions, type TestWorkspace } from '../../test/clientWorkspace'
import { actionSpec, declaredActions } from '@kernel/interaction'
import { storedShortcut } from '@kernel/interaction/contract'
import { setRuntimeResolver } from '@kernel/rpc/client'
import { RpcError, type RuntimeProxy } from '@kernel/rpc/contract'
import { canRunAction, registerActions, requestPanelRename, runAction, onPanelRenameRequest, onPanelShortcut } from './actions'
import { creationMenuItems, creationPick, worktreeChoices } from './creation'
import { registerPanelActions } from './panelActions'
import { closePanel, closePanels, registerPanelCloseGuard } from './close'
import { installMockClientUi } from '../../test/clientUi'
import { panelMenuItems, registerPanelMenuItems, runPanelMenuItem } from './panelMenu'
import { renamePanel } from './panelTitle'
import { placeTargetFor } from '@panels/framework/contract'
import { documentStoreFor } from '@client/document'
import { createPanel, newId } from './createPanel'
import { creatableDefinitions, panelDefinition, placeholderDefinition, registerPanelDefinitions } from './definitions'
import { activatePanel, focusedLeafPanelId, newPanelNear } from './focus'
import { canMoveIntoDock, moveIntoDock } from './moveIntoDock'
import { CANVAS_REVEAL_INTENT, endPeek, installRevealHooks, peekPanel, revealPanel } from './reveal'
import { movePanelToWorktree } from './worktree'

beforeAll(() => registerPanelDefinitions(testPanelDefinitions()))

const main = { windowId: MAIN_WINDOW }
const rect = { origin: { x: 0, y: 0 }, size: { width: 400, height: 300 } }

function fixture() {
  return buildDocument([
    add('cv', { to: 'window', ...main }, 'canvas', { canvasId: 'C' }),
    add('t1', { to: 'window', ...main }, 'terminal', { worktreeId: 'wt' }),
    add('a', { to: 'canvas', canvasId: 'C', nodeId: 'N1', stackId: 'ns1', rect }),
  ])
}

/** This client's main window layout: one stack s1. */
const S1 = { layouts: { [MAIN_WINDOW]: { kind: 'stack' as const, id: 's1', panels: ['cv', 't1'] } } }

let ws: TestWorkspace | null = null
afterEach(() => {
  endPeek()
  ws?.detach()
  ws = null
})

describe('createPanel', () => {
  it('goes after `near` in its stack, inherits its worktree, and becomes the shown, focused tab', () => {
    ws = attachTestWorkspace('w', fixture(), undefined, S1)
    const id = createPanel('w', 'editor', { near: 't1' })!
    const doc = ws.confirmed()
    expect(placementOf(doc, id)).toMatchObject({ kind: 'window', windowId: MAIN_WINDOW })
    expect(ws.layouts.layoutOf(MAIN_WINDOW)).toMatchObject({ kind: 'stack', panels: ['cv', 't1', id] })
    expect(doc.panels[id]).toMatchObject({ type: 'editor', title: 'editor', worktreeId: 'wt' })
    expect(ws.state.getSnapshot().activeTabs[ws.layouts.stackOf(id)!]).toBe(id)
    expect(ws.state.getSnapshot().focusedPanelId).toBe(id)
  })

  it('gives a type that runs in no checkout no worktree from `near`', () => {
    ws = attachTestWorkspace('w', fixture(), undefined, S1)
    const id = createPanel('w', 'browser', { near: 't1' })!
    expect(ws.confirmed().panels[id].worktreeId).toBeUndefined()
  })

  it('near a canvas panel or a panel on a canvas: a new node on that canvas', () => {
    ws = attachTestWorkspace('w', fixture(), undefined, S1)
    const onCanvas = createPanel('w', 'terminal', { near: 'cv' })!
    const beside = createPanel('w', 'terminal', { near: 'a' })!
    const doc = ws.confirmed()
    expect(placementOf(doc, onCanvas)).toMatchObject({ kind: 'node', dock: { canvasId: 'C' } })
    expect(placementOf(doc, beside)).toMatchObject({ kind: 'node', dock: { canvasId: 'C' } })
  })

  it('at a position near a canvas panel (a dropped file): a new node at that point', () => {
    ws = attachTestWorkspace('w', fixture(), undefined, S1)
    const id = createPanel('w', 'editor', { near: 'cv', position: { x: 2000, y: 1000 } })!
    const { nodes } = ws.confirmed().canvases.C
    const node = Object.values(nodes).find((n) => n.dock.kind === 'stack' && n.dock.panels.includes(id))!
    expect(node.rect.origin).toEqual({ x: 2000, y: 1000 })
  })

  it('a type that cannot live on a canvas goes into the canvas panel\'s window, after it on this client', () => {
    const canvas = testPanelDefinitions().find((d) => d.type === 'canvas')!
    expect(placeTargetFor(fixture(), canvas, { near: 'a' }, newId)).toEqual({ to: 'window', ...main, after: 'cv' })
    ws = attachTestWorkspace('w', buildDocument([add('t2', { to: 'window', ...main })], fixture()))
    ws.layouts.place(MAIN_WINDOW, 't2', { to: 'split', beside: ws.layouts.stackOf('t1')!, side: 'right' })
    const id = createPanel('w', 'canvas', { near: 'a' })!
    expect(ws.layouts.stackOf(id)).toBe(ws.layouts.stackOf('cv'))
    expect(ws.layouts.layoutOf(MAIN_WINDOW)).toMatchObject({ kind: 'split', children: [{ panels: ['cv', id, 't1'] }, { panels: ['t2'] }] })
  })

  it('without options: the main window, in this client\'s one stack', () => {
    ws = attachTestWorkspace('w')
    const first = createPanel('w', 'terminal')!
    const second = createPanel('w', 'terminal')!
    expect(ws.confirmed().windows.main.panels).toEqual([first, second])
    expect(ws.layouts.stackOf(second)).toBe(ws.layouts.stackOf(first))
  })

  it('a spot puts the new panel there in this client\'s layout', () => {
    ws = attachTestWorkspace('w', fixture(), undefined, S1)
    const id = createPanel('w', 'terminal', { at: { to: 'window', ...main }, spot: { to: 'split', beside: ws.layouts.stackOf('t1')!, side: 'left' } })!
    expect(ws.layouts.layoutOf(MAIN_WINDOW)).toMatchObject({ kind: 'split', direction: 'horizontal', children: [{ panels: [id] }, { panels: ['cv', 't1'] }] })
  })

  it('an unknown type creates nothing', () => {
    ws = attachTestWorkspace('w')
    expect(createPanel('w', 'nope')).toBeNull()
  })
})

describe('moveIntoDock', () => {
  it('moves a canvas panel to right after its canvas panel, shown and focused; its emptied node goes', () => {
    ws = attachTestWorkspace('w', fixture(), undefined, S1)
    expect(canMoveIntoDock('w', 't1')).toBe(false)
    expect(moveIntoDock('w', 't1')).toBe(false)
    expect(canMoveIntoDock('w', 'a')).toBe(true)
    expect(moveIntoDock('w', 'a')).toBe(true)
    const doc = ws.confirmed()
    expect(placementOf(doc, 'a')).toMatchObject({ kind: 'window', windowId: MAIN_WINDOW })
    expect(ws.layouts.layoutOf(MAIN_WINDOW)).toMatchObject({ kind: 'stack', panels: ['cv', 'a', 't1'] })
    expect(doc.canvases.C.nodes.N1).toBeUndefined()
    expect(ws.state.getSnapshot().activeTabs[ws.layouts.stackOf('a')!]).toBe('a')
    expect(ws.state.getSnapshot().focusedPanelId).toBe('a')
  })
})

describe('closing', () => {
  it('asks the type guard with a session, then removes', async () => {
    ws = attachTestWorkspace('w', fixture(), undefined, S1)
    const guard = vi.fn().mockResolvedValue(true)
    const stop = registerPanelCloseGuard('terminal', guard)
    expect(await closePanel('w', 't1')).toBe(true)
    expect(guard).toHaveBeenCalledWith(expect.objectContaining({ workspaceId: 'w', record: expect.objectContaining({ id: 't1' }) }))
    expect(ws.confirmed().panels.t1).toBeUndefined()
    stop()
  })

  it('closing several panels asks once first; a no keeps them all, unguarded', async () => {
    ws = attachTestWorkspace('w', fixture(), undefined, S1)
    const confirm = vi.fn().mockResolvedValue(false)
    installMockClientUi({ confirm })
    const guard = vi.fn().mockResolvedValue(true)
    const stop = registerPanelCloseGuard('terminal', guard)
    expect(await closePanels('w', ['t1', 'cv', 'gone'])).toBe(false)
    expect(confirm).toHaveBeenCalledWith('Close 2 panels?')
    expect(guard).not.toHaveBeenCalled()
    expect(await closePanel('w', 't1')).toBe(true)
    expect(confirm).toHaveBeenCalledTimes(1)
    stop()
  })

  it('a declining guard keeps every panel', async () => {
    ws = attachTestWorkspace('w', fixture(), undefined, S1)
    installMockClientUi({ confirm: vi.fn().mockResolvedValue(true) })
    const stop = registerPanelCloseGuard('terminal', () => false)
    expect(await closePanels('w', ['t1', 'cv'])).toBe(false)
    expect(Object.keys(ws.confirmed().panels).sort()).toEqual(['a', 'cv', 't1'])
    stop()
  })

  it('closing a canvas asks for the panels on it too', async () => {
    ws = attachTestWorkspace('w', fixture(), undefined, S1)
    const seen: string[] = []
    const stop = registerPanelCloseGuard('terminal', ({ record }) => { seen.push(record.id); return true })
    await closePanel('w', 'cv')
    expect(seen).toEqual(['a'])
    expect(ws.confirmed().panels.a).toBeUndefined()
    stop()
  })

  it('panels a guard moved out of the close are not asked about and stay', async () => {
    ws = attachTestWorkspace('w', fixture(), undefined, S1)
    const seen: string[] = []
    const stopTerminal = registerPanelCloseGuard('terminal', ({ record }) => { seen.push(record.id); return true })
    const stopCanvas = registerPanelCloseGuard('canvas', ({ workspaceId }) => {
      documentStoreFor(workspaceId)!.propose({ kind: 'placePanel', id: 'a', at: { to: 'window', ...main } })
      return true
    })
    expect(await closePanel('w', 'cv')).toBe(true)
    expect(seen).toEqual([])
    expect(ws.confirmed().panels.a).toBeDefined()
    expect(ws.confirmed().panels.cv).toBeUndefined()
    stopTerminal()
    stopCanvas()
  })
})

describe('focus and reveal', () => {
  it('a focused canvas descends into its active node', () => {
    ws = attachTestWorkspace('w', fixture(), undefined, S1)
    ws.state.focus('cv')
    expect(focusedLeafPanelId('w')).toBe('cv')
    ws.state.setSelection('C', { nodes: ['N1'], active: null })
    expect(focusedLeafPanelId('w')).toBe('cv')
    ws.state.setSelection('C', { nodes: ['N1'], active: 'N1' })
    expect(focusedLeafPanelId('w')).toBe('a')
  })

  it('reveal selects the tabs up the chain, the node, and asks the canvas to centre it', async () => {
    ws = attachTestWorkspace('w', fixture(), undefined, S1)
    ws.state.setActiveTab('s1', 't1')
    expect(await revealPanel('w', 'a')).toBe(true)
    const state = ws.state.getSnapshot()
    expect(state.activeTabs).toMatchObject({ s1: 'cv', ns1: 'a' })
    expect(state.selection.C).toEqual({ nodes: ['N1'], active: 'N1' })
    expect(state.focusedPanelId).toBe('a')
    expect(ws.state.takeIntents('cv')).toEqual([expect.objectContaining({ kind: CANVAS_REVEAL_INTENT, data: { nodeId: 'N1', panelId: 'a' } })])
  })

  it('a peek shows the panel without focus, and ending it puts the tabs back', () => {
    ws = attachTestWorkspace('w', fixture(), undefined, S1)
    ws.state.setActiveTab('s1', 't1')
    peekPanel('w', 'a')
    expect(ws.state.getSnapshot()).toMatchObject({ activeTabs: { s1: 'cv', ns1: 'a' }, peekedPanelId: 'a', focusedPanelId: null })
    expect(ws.state.takeIntents('cv')).toEqual([])
    endPeek()
    expect(ws.state.getSnapshot()).toMatchObject({ activeTabs: { s1: 't1' }, peekedPanelId: null })
  })

  it('peeking the next panel replaces the peeked one without clearing it in between', () => {
    ws = attachTestWorkspace('w', fixture(), undefined, S1)
    ws.state.setActiveTab('s1', 't1')
    peekPanel('w', 'a')
    const seen: Array<string | null> = []
    const stop = ws.state.subscribe(() => seen.push(ws!.state.getSnapshot().peekedPanelId))
    peekPanel('w', 't1')
    stop()
    expect(seen).not.toContain(null)
    expect(ws.state.getSnapshot()).toMatchObject({ activeTabs: { s1: 't1' }, peekedPanelId: 't1' })
  })

  it('a reveal or activation in a workspace nothing drew yet selects the tab of the saved split', async () => {
    const layouts = { [MAIN_WINDOW]: { kind: 'split' as const, id: 'h', direction: 'horizontal' as const, ratios: [0.5, 0.5], children: [
      { kind: 'stack' as const, id: 's1', panels: ['t1'] }, { kind: 'stack' as const, id: 's2', panels: ['t2', 'cv'] },
    ] } }
    ws = attachTestWorkspace('w', buildDocument([add('t2', { to: 'window', ...main })], fixture()), undefined, { layouts })
    expect(await revealPanel('w', 'a')).toBe(true)
    expect(ws.state.getSnapshot().activeTabs).toMatchObject({ s2: 'cv', ns1: 'a' })
    expect(activatePanel('w', 't2')).toBe(true)
    expect(ws.state.getSnapshot().activeTabs).toMatchObject({ s2: 't2' })
  })

  it('a reveal while peeking keeps what the peek showed', async () => {
    ws = attachTestWorkspace('w', fixture(), undefined, S1)
    ws.state.setActiveTab('s1', 't1')
    peekPanel('w', 'a')
    expect(await revealPanel('w', 'a')).toBe(true)
    endPeek()
    expect(ws.state.getSnapshot()).toMatchObject({ activeTabs: { s1: 'cv' }, peekedPanelId: null, focusedPanelId: 'a' })
  })

  it('a peek in another workspace shows it, and ending the peek goes back', async () => {
    ws = attachTestWorkspace('w', fixture(), undefined, S1)
    let shown = 'other'
    const stop = installRevealHooks({ shownWorkspace: () => shown, selectWorkspace: (id) => { shown = id } })
    try {
      peekPanel('w', 'a')
      await vi.waitFor(() => expect(ws!.state.getSnapshot().peekedPanelId).toBe('a'))
      expect(shown).toBe('w')
      endPeek()
      expect(shown).toBe('other')
      expect(ws.state.getSnapshot().peekedPanelId).toBeNull()
    } finally {
      stop()
    }
  })

  it('a peek that ends while another workspace still opens leaves nothing of the peek before it', () => {
    ws = attachTestWorkspace('w', fixture(), undefined, S1)
    ws.state.setActiveTab('s1', 't1')
    let shown = 'w'
    const stop = installRevealHooks({
      shownWorkspace: () => shown,
      selectWorkspace: (id) => { shown = id; return new Promise(() => {}) },
    })
    try {
      peekPanel('w', 'a')
      peekPanel('other', 'b')
      endPeek()
      expect(shown).toBe('w')
      expect(ws.state.getSnapshot()).toMatchObject({ activeTabs: { s1: 't1' }, peekedPanelId: null })
    } finally {
      stop()
    }
  })
})

describe('movePanelToWorktree', () => {
  it('switches through the session, and again with the answer when it would stop work', async () => {
    ws = attachTestWorkspace('w', fixture(), undefined, S1)
    const op = vi.fn(async ({ op: sent }: { op: { discard?: boolean } }) => {
      if (!sent.discard) throw new RpcError('dirty', 'vite is running')
    })
    const stop = setRuntimeResolver(() => ({ session: { op } }) as unknown as RuntimeProxy)
    try {
      const confirm = vi.fn(async () => false)
      installMockClientUi({ confirm })
      await movePanelToWorktree('w', 't1', 'other', '/repo')
      expect(op.mock.calls.map(([call]) => call)).toEqual([{ panelId: 't1', op: { kind: 'switchWorktree', worktreeId: 'other' } }])
      confirm.mockResolvedValue(true)
      await movePanelToWorktree('w', 't1', '/repo', '/repo')
      expect(op).toHaveBeenLastCalledWith({ panelId: 't1', op: { kind: 'switchWorktree', worktreeId: null, discard: true } })
      // The session moves its own record.
      expect(ws.confirmed().panels.t1.worktreeId).toBe('wt')
    } finally {
      stop()
    }
  })

  it('says when the interrupted agent continues in the other worktree', async () => {
    ws = attachTestWorkspace('w', fixture())
    let data: unknown = { resumes: true }
    const stop = setRuntimeResolver(() => ({ session: { op: async () => { throw new RpcError('dirty', 'Claude Code is working in A', data) } } }) as unknown as RuntimeProxy)
    try {
      const confirm = vi.fn(async (_message: string) => false)
      installMockClientUi({ confirm })
      await movePanelToWorktree('w', 't1', 'other', '/repo')
      expect(confirm).toHaveBeenLastCalledWith('Claude Code is working in A. Interrupt it and continue its session in the other worktree?')
      data = { processName: 'vite' }
      await movePanelToWorktree('w', 't1', 'other', '/repo')
      expect(confirm).toHaveBeenLastCalledWith('Claude Code is working in A. Switch the worktree anyway?')
    } finally {
      stop()
    }
  })

  it('rebinds a panel whose type does not switch', async () => {
    ws = attachTestWorkspace('w', fixture(), undefined, S1)
    const id = createPanel('w', 'surface', { worktreeId: 'wt' })!
    expect(ws.confirmed().panels[id].worktreeId).toBe('wt')
    const stop = setRuntimeResolver(() => ({}) as unknown as RuntimeProxy)
    await movePanelToWorktree('w', id, '/repo', '/repo')
    stop()
    expect(ws.confirmed().panels[id].worktreeId ?? null).toBeNull()
  })
})

describe('actions', () => {
  it('declares and binds in one call, runs by id, and withdraws both', async () => {
    const handler = vi.fn()
    const stop = registerActions({ 'test.action': { title: 'Test', key: storedShortcut('j', { command: true }) } }, { 'test.action': { run: handler } })
    expect(actionSpec('test.action')?.title).toBe('Test')
    expect(await runAction('test.action', { workspaceId: 'w' })).toBe(true)
    expect(handler).toHaveBeenCalledWith({ workspaceId: 'w' })
    stop()
    expect(actionSpec('test.action')).toBeUndefined()
    expect(await runAction('test.action', { workspaceId: 'w' })).toBe(false)
  })

  it('does not run an action that is disabled for the context', async () => {
    const run = vi.fn()
    const stop = registerActions({ 'test.gated': { title: 'Gated' } }, { 'test.gated': { run, enabled: ({ workspaceId }) => workspaceId === 'ok' } })
    expect(canRunAction('test.gated', { workspaceId: 'no' })).toBe(false)
    expect(await runAction('test.gated', { workspaceId: 'no' })).toBe(false)
    expect(await runAction('test.gated', { workspaceId: 'ok' })).toBe(true)
    expect(run).toHaveBeenCalledTimes(1)
    stop()
  })

  it('derives a new-panel action per creatable type, in creation order', async () => {
    ws = attachTestWorkspace('w', fixture(), undefined, S1)
    const created: string[] = []
    const stop = registerPanelActions((type, { workspaceId }) => { created.push(type); createPanel(workspaceId!, type) })
    const ids = declaredActions().map((a) => a.id).filter((id) => id.startsWith('panel.new.'))
    expect(ids).toEqual(creatableDefinitions().map((d) => `panel.new.${d.type}`))
    expect(actionSpec('panel.new.terminal')).toMatchObject({ title: 'New Terminal', menu: { bar: 'file', group: 'new' } })
    // A held chord makes one panel; a page doesn't keep the key.
    expect(actionSpec('panel.new.terminal')?.keys).toEqual({ noRepeat: true, fromGuests: true })
    expect(actionSpec('panel.new.canvas')).toBeUndefined()
    await runAction('panel.new.editor', { workspaceId: 'w' })
    expect(created).toEqual(['editor'])
    expect(Object.values(ws.confirmed().panels).filter((p) => p.type === 'editor')).toHaveLength(1)
    stop()
    expect(actionSpec('panel.new.editor')).toBeUndefined()
  })

  it('panel commands run only while a panel of the type is focused', async () => {
    const terminal = panelDefinition('terminal')!
    registerPanelDefinitions([{ ...terminal, commands: [{ id: 'restart', title: 'Restart', op: { kind: 'restart' }, menu: true }] }])
    ws = attachTestWorkspace('w', fixture(), undefined, S1)
    const stop = registerPanelActions(() => {})
    expect(actionSpec('panel.terminal.restart')?.menu).toEqual({ bar: 'panel', group: 'terminal', submenu: terminal.label })
    ws.state.focus('t1')
    expect(canRunAction('panel.terminal.restart', { workspaceId: 'w' })).toBe(true)
    ws.state.focus('cv')
    expect(canRunAction('panel.terminal.restart', { workspaceId: 'w' })).toBe(false)
    stop()
    registerPanelDefinitions([terminal])
  })

  it('a panel command with a key and no op is run by the focused view of the type', async () => {
    const terminal = panelDefinition('terminal')!
    const find = storedShortcut('f', { command: true })
    registerPanelDefinitions([{ ...terminal, commands: [{ id: 'find', title: 'Find', key: find }] }])
    ws = attachTestWorkspace('w', fixture(), undefined, S1)
    const stop = registerPanelActions(() => {})
    const views: [string, string, string][] = []
    const off = onPanelShortcut((workspaceId, panelId, action) => { views.push([workspaceId, panelId, action]); return true })
    expect(actionSpec('panel.terminal.find')).toMatchObject({ title: 'Find', key: find })
    ws.state.focus('t1')
    expect(await runAction('panel.terminal.find', { workspaceId: 'w' })).toBe(true)
    expect(views).toEqual([['w', 't1', 'panel.terminal.find']])
    off()
    stop()
    registerPanelDefinitions([terminal])
  })

  it('hands a rename request to the docks', () => {
    const renames: string[] = []
    const off = onPanelRenameRequest((_, id) => renames.push(id))
    requestPanelRename('w', 't1')
    expect(renames).toEqual(['t1'])
    off()
  })

  it('a new panel goes beside the focused leaf: the active node, not its canvas', () => {
    ws = attachTestWorkspace('w', fixture(), undefined, S1)
    ws.state.focus('cv')
    ws.state.setSelection('C', { nodes: ['N1'], active: 'N1' })
    expect(newPanelNear('w')).toBe(focusedLeafPanelId('w'))
    expect(newPanelNear('w')).toBe('a')
  })

  it('with two canvas tabs, a new panel goes on the one shown, not on the hidden one', () => {
    ws = attachTestWorkspace('w', buildDocument([add('cv2', { to: 'window', ...main }, 'canvas', { canvasId: 'C2' })], fixture()))
    activatePanel('w', 'cv2')
    const onShown = createPanel('w', 'terminal', { near: newPanelNear('w')! })!
    activatePanel('w', 'cv')
    const onOther = createPanel('w', 'terminal', { near: newPanelNear('w')! })!
    expect(placementOf(ws.confirmed(), onShown)).toMatchObject({ kind: 'node', dock: { canvasId: 'C2' } })
    expect(placementOf(ws.confirmed(), onOther)).toMatchObject({ kind: 'node', dock: { canvasId: 'C' } })
  })
})

describe('panel menus', () => {
  it('contributions, then the panel actions that can run on it, then the surface\'s items; a rename goes back to the asking surface', async () => {
    ws = attachTestWorkspace('w', fixture(), undefined, S1)
    const renamed: string[] = []
    const stopActions = registerActions(
      {
        renameIt: { title: 'Rename Panel', menu: { bar: 'file', group: 'close' }, contextMenus: ['panel'] },
        dockIt: { title: 'Move Panel into Dock', menu: { bar: 'window', group: 'dock' }, contextMenus: ['panel'] },
      },
      {
        renameIt: { run: ({ workspaceId, panelId }) => requestPanelRename(workspaceId!, panelId!) },
        dockIt: { run: () => {}, enabled: ({ workspaceId, panelId }) => canMoveIntoDock(workspaceId!, panelId!) },
      },
    )
    const stopItems = registerPanelMenuItems({ items: () => [{ id: 'mine', label: 'Mine' }], run: (id) => id === 'mine' })
    const offDock = onPanelRenameRequest((_, id) => renamed.push(`dock:${id}`))
    expect(panelMenuItems('w', 't1', [[{ id: 'extra', label: 'Extra' }]]).map((i) => i.id ?? '-')).toEqual(['mine', '-', 'renameIt', '-', 'extra'])
    expect(panelMenuItems('w', 'a').map((i) => i.id ?? '-')).toEqual(['mine', '-', 'renameIt', '-', 'dockIt'])
    expect(await runPanelMenuItem('w', 't1', 'renameIt', { rename: () => renamed.push('row') })).toBe(true)
    expect(await runPanelMenuItem('w', 't1', 'renameIt')).toBe(true)
    expect(renamed).toEqual(['row', 'dock:t1'])
    expect(await runPanelMenuItem('w', 't1', 'extra')).toBe(false)
    offDock()
    stopItems()
    stopActions()
  })

  it('an inline rename writes only an edit of the label it started from', () => {
    ws = attachTestWorkspace('w', fixture(), undefined, S1)
    const label = ws.confirmed().panels.t1.title || 'terminal'
    expect(renamePanel('w', 't1', `  ${label} `)).toBe(false)
    expect(renamePanel('w', 't1', '   ')).toBe(false)
    expect(renamePanel('w', 't1', ' Build ')).toBe(true)
    expect(ws.confirmed().panels.t1.title).toBe('Build')
  })

  it('one placeholder lookup; on a canvas only one that can live there', () => {
    expect(placeholderDefinition()?.type).toBe('surface')
    expect(placeholderDefinition({ onCanvas: true })?.canLiveOnCanvas ?? true).toBe(true)
  })
})

describe('creation menus', () => {
  const worktrees = worktreeChoices({
    b: { id: 'b', path: '/repo/.cate/worktrees/feat', color: '#000', label: 'feat', status: 'ready' },
    a: { id: 'a', path: '/repo', color: '#fff', status: 'ready' },
    c: { id: 'c', path: '/repo/.cate/worktrees/new', color: '#000', status: 'creating' },
  }, '/repo')

  it('offers each ready worktree for a type created in a checkout', () => {
    expect(worktrees.map((w) => w.label)).toEqual(['repo (primary)', 'feat'])
    const terminal = { ...panelDefinition('terminal')!, creation: { order: 1, inWorktree: true } }
    const editor = panelDefinition('editor')!
    const items = creationMenuItems([terminal, editor], worktrees)
    expect(items).toEqual([
      { label: 'New Terminal', action: 'panel.new.terminal', submenu: [{ id: 'new:terminal:a', label: 'repo (primary)' }, { id: 'new:terminal:b', label: 'feat' }] },
      { id: 'new:editor', label: 'New Editor', action: 'panel.new.editor' },
    ])
    expect(creationMenuItems([terminal], worktrees.slice(0, 1))).toEqual([{ id: 'new:terminal', label: 'New Terminal', action: 'panel.new.terminal' }])
  })

  it('turns a pick into the type and its checkout', () => {
    expect(creationPick('new:terminal:b', worktrees)).toEqual({ type: 'terminal', options: { worktreeId: 'b', cwd: '/repo/.cate/worktrees/feat' } })
    expect(creationPick('new:editor', worktrees)).toEqual({ type: 'editor', options: {} })
    expect(creationPick('close', worktrees)).toBeNull()
    expect(creationPick(null, worktrees)).toBeNull()
  })
})
