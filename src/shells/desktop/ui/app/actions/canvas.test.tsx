import { afterAll, afterEach, describe, expect, it, vi } from 'vitest'
import { rect } from '@workspace/canvas/contract'
import { registerPanelDefinitions, runAction } from '@client/host'
import { declaredActions } from '@kernel/interaction'
import { setMachineResolver } from '@kernel/rpc/client'
import { THIS_MACHINE } from '@client/machines'
import { createClientIdentity, installClientIdentity } from '@client/connections'
import { canvasViewFor, resetCanvasViews, useCanvasUi } from '../../client/layout/canvas'
import { canvasDocument } from '../../client/layout/canvas/testing.canvas'
import { attachTestWorkspace, testPanelDefinitions, type TestWorkspace } from '../../../../../test/clientWorkspace'
import { useUIStore } from '../state/uiStore'
import { registerCanvasActions } from './canvas'
import { act } from 'react'
import { createRoot } from 'react-dom/client'
import { ListDialog } from '../../kernel/interaction'
import { handleShortcutKey, keyContext } from './useShortcuts'

registerPanelDefinitions(testPanelDefinitions().map((d) => (d.type === 'terminal' ? { ...d, ownsKeyboard: true } : d)))
Object.defineProperty(navigator, 'platform', { value: 'MacIntel', configurable: true })
// The canvas actions and raw keys, as the window registers them.
afterAll(registerCanvasActions())

const press = (key: string, init: KeyboardEventInit = {}) => {
  const event = new KeyboardEvent('keydown', { key, cancelable: true, ...init })
  handleShortcutKey(event)
  return event
}

let ws: TestWorkspace | null = null
afterEach(() => {
  resetCanvasViews()
  ws?.detach()
  ws = null
  useUIStore.setState({ selectedWorkspaceId: null })
})

function setup() {
  ws = attachTestWorkspace('ws', canvasDocument([
    { nodeId: 'a', panelId: 'pa', rect: rect(0, 0, 400, 300) },
    { nodeId: 'b', panelId: 'pb', rect: rect(500, 0, 400, 300) },
  ]))
  useUIStore.setState({ selectedWorkspaceId: 'ws' })
  const store = canvasViewFor('ws', 'c1')!
  const deleteSelection = vi.fn(async () => {})
  store.setState({ deleteSelection })
  return { store, deleteSelection }
}

describe('canvas keys', () => {
  it('Delete closes a multi-selection made after a shell was focused', () => {
    const { store, deleteSelection } = setup()
    store.getState().focusNode('a')
    store.getState().selectNodes(['b'], true)
    expect(keyContext().keyboardOwned).toBe(false)
    expect(press('Delete').defaultPrevented).toBe(true)
    expect(deleteSelection).toHaveBeenCalledOnce()
  })

  it('a focused shell keeps Delete', () => {
    const { store, deleteSelection } = setup()
    store.getState().focusNode('a')
    expect(keyContext().keyboardOwned).toBe(true)
    expect(press('Delete').defaultPrevented).toBe(false)
    expect(deleteSelection).not.toHaveBeenCalled()
  })

  it('Cmd+A selects every panel, but a text field keeps it', () => {
    const { store } = setup()
    const input = document.createElement('input')
    document.body.appendChild(input)
    try {
      input.focus()
      expect(press('a', { code: 'KeyA', metaKey: true }).defaultPrevented).toBe(false)
      expect(store.getState().selection).toEqual([])
      input.blur()
      expect(press('a', { code: 'KeyA', metaKey: true }).defaultPrevented).toBe(true)
      expect([...store.getState().selection].sort()).toEqual(['a', 'b'])
    } finally {
      input.remove()
    }
  })

  it('Space toggles the hand tool on the canvas, not on a focused button', () => {
    setup()
    useCanvasUi.getState().setActiveTool('select')
    const button = document.createElement('button')
    document.body.appendChild(button)
    try {
      button.focus()
      expect(press(' ', { code: 'Space' }).defaultPrevented).toBe(false)
      expect(useCanvasUi.getState().activeTool).toBe('select')
      button.blur()
      expect(press(' ', { code: 'Space' }).defaultPrevented).toBe(true)
      expect(useCanvasUi.getState().activeTool).toBe('hand')
    } finally {
      button.remove()
      useCanvasUi.getState().setActiveTool('select')
    }
  })

  it('keys go to an open dialog, not the canvas behind it: Backspace deletes nothing', () => {
    ;(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true
    const { store, deleteSelection } = setup()
    store.getState().selectNodes(['a', 'b'])
    const host = document.createElement('div')
    document.body.appendChild(host)
    const root = createRoot(host)
    try {
      act(() => root.render(<ListDialog title="Dialog" ariaLabel="Dialog" onClose={() => {}}><button type="button">Row</button></ListDialog>))
      expect(keyContext().overlayOpen).toBe(true)
      for (const key of ['Backspace', 'Delete', 'Enter', ' ']) {
        expect(press(key, { code: key === ' ' ? 'Space' : key }).defaultPrevented).toBe(false)
      }
      expect(deleteSelection).not.toHaveBeenCalled()
      act(() => root.unmount())
      expect(keyContext().overlayOpen).toBe(false)
      press('Backspace')
      expect(deleteSelection).toHaveBeenCalledOnce()
    } finally {
      host.remove()
    }
  })
})

describe('areas and notes', () => {
  it('New Note and New Area are in the canvas menu and run at its point or around the selection', async () => {
    installClientIdentity(createClientIdentity({ device: { name: 'd', publicKey: 'FP' }, features: [] }))
    const { store } = setup()
    const offered = declaredActions().filter(({ spec }) => spec.contextMenus?.includes('canvas')).map(({ id }) => id)
    expect(offered).toEqual(expect.arrayContaining(['newNote', 'newArea']))
    await runAction('newNote', { workspaceId: 'ws', canvasId: 'c1', point: { x: 2000, y: 0 } })
    const doc = () => ws!.document.getSnapshot().canvases.c1
    expect(Object.values(doc().notes).map((n) => n.rect.origin)).toEqual([{ x: 2000, y: 0 }])
    store.getState().selectNodes(['a', 'b'], false)
    await runAction('newArea', { workspaceId: 'ws' })
    expect(Object.values(doc().areas).map((a) => a.rect)).toEqual([rect(-40, -40, 980, 380)])
  })
})

it('Toggle Keep Awake works on this computer while no workspace is shown', async () => {
  let requested = false
  const power = { get: async () => ({ requested }), set: vi.fn(async ({ duration }: { duration: unknown }) => { requested = duration !== false }) }
  const stop = setMachineResolver((key) => key === THIS_MACHINE ? { power } as never : null)
  try {
    useUIStore.setState({ selectedWorkspaceId: null })
    await runAction('toggleKeepAwake', { workspaceId: null } as never)
    await vi.waitFor(() => expect(power.set).toHaveBeenLastCalledWith({ duration: null }))
    await runAction('toggleKeepAwake', { workspaceId: null } as never)
    await vi.waitFor(() => expect(power.set).toHaveBeenLastCalledWith({ duration: false }))
  } finally { stop() }
})
