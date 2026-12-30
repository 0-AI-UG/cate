// The canvas actions: zoom, navigation, panning, arrangement, tools, the
// minimap and the canvas toolbar's menus, on the canvas a request names (its
// context menu) or else the one the window's focus is on (activeCanvasId). Also
// the raw canvas keys that are not shortcut actions: Space for the hand tool,
// Escape and Enter.

import { defineActions, storedShortcut } from '@kernel/interaction/contract'
import { tryMachineFor } from '@kernel/rpc/client'
import { clientStateFor, documentStoreFor } from '@client/document'
import { machineOf, THIS_MACHINE } from '@client/machines'
import { closePanel, dockLeaf, focusPanel, registerActions, type ActionBinding, type ActionContext } from '@client/host'
import {
  activeCanvasId,
  addCanvasArea,
  addCanvasNote,
  editItem,
  selectionSize,
  soleSelectedItem,
  canvasViewFor,
  focusedNodeId,
  requestCanvasToolbarAction,
  ZOOM_STEP,
  useCanvasUi,
  type CanvasToolbarAction,
  type CanvasViewStore,
} from '../../client/layout/canvas'
import { canvasPanelOf } from '@workspace/document/contract'
import { useUIStore } from '../state/uiStore'
import { registerKeyHandler, type KeyContext } from './useShortcuts'

const key = storedShortcut
// Cmd+arrows are line start/end in a shell, a text field and Monaco.
const arrows = { yieldToOverlay: true, yieldToText: true, yieldToKeyboardOwner: true } as const
const pans = { yieldToOverlay: true, yieldToText: true } as const
/** Canvas keys that never take a key from typing, a shell or a list. */
const canvasKeys = { yieldToText: true, yieldToKeyboardOwner: true, yieldToOverlay: true, yieldToList: true } as const

export const CANVAS_ACTIONS = defineActions({
  // From a web page too, so a focused browser's claim zooms the page.
  zoomIn: { title: 'Zoom In', key: key('=', { command: true }), aliasKeys: [key('=', { command: true, shift: true }), key('+', { command: true })], menu: { bar: 'view', group: 'zoom', order: 0 }, keys: { fromGuests: true } },
  zoomOut: { title: 'Zoom Out', key: key('-', { command: true }), menu: { bar: 'view', group: 'zoom', order: 1 }, keys: { fromGuests: true } },
  zoomReset: { title: 'Reset Zoom', key: key('0', { command: true }), menu: { bar: 'view', group: 'zoom', order: 2 }, keys: { fromGuests: true } },
  zoomToFit: { title: 'Zoom to Fit', key: key('1', { command: true }), menu: { bar: 'view', group: 'zoom', order: 3 }, contextMenus: ['canvas'] },
  zoomToSelection: { title: 'Zoom to Selection', key: key('2', { command: true }) },
  newNote: { title: 'New Note', contextMenus: ['canvas'] },
  newArea: { title: 'New Area (Around Selection)', contextMenus: ['canvas'] },
  focusNext: { title: 'Next Panel', key: key('\t', { control: true }), menu: { bar: 'go', group: 'panels', order: 0 } },
  focusPrevious: { title: 'Previous Panel', key: key('\t', { shift: true, control: true }), menu: { bar: 'go', group: 'panels', order: 1 } },
  autoLayout: { title: 'Auto Layout Canvas', key: key('l', { command: true, shift: true }), contextMenus: ['canvas'], keys: { yieldToText: true } },
  tidyGrid: { title: 'Tidy Selection into Grid', key: key('g', { command: true }), keys: { yieldToText: true, yieldToKeyboardOwner: true, yieldToOverlay: true } },
  navigateUp: { title: 'Navigate to Panel Above', key: key('↑', { command: true }), palette: false, keys: arrows },
  navigateDown: { title: 'Navigate to Panel Below', key: key('↓', { command: true }), palette: false, keys: arrows },
  navigateLeft: { title: 'Navigate to Panel Left', key: key('←', { command: true }), palette: false, keys: arrows },
  navigateRight: { title: 'Navigate to Panel Right', key: key('→', { command: true }), palette: false, keys: arrows },
  panUp: { title: 'Pan Canvas Up', key: key('↑', { shift: true }), palette: false, keys: pans },
  panDown: { title: 'Pan Canvas Down', key: key('↓', { shift: true }), palette: false, keys: pans },
  panLeft: { title: 'Pan Canvas Left', key: key('←', { shift: true }), palette: false, keys: pans },
  panRight: { title: 'Pan Canvas Right', key: key('→', { shift: true }), palette: false, keys: pans },
  deleteNode: { title: 'Delete Focused Panel', key: key('Backspace', { command: true }), keys: { noRepeat: true, yieldToText: true, yieldToKeyboardOwner: true, yieldToList: true } },
  selectAllNodes: { title: 'Select All', key: key('a', { command: true }), palette: false, keys: canvasKeys },
  deleteSelection: { title: 'Delete Selection', key: key('Backspace'), aliasKeys: [key('delete')], palette: false, keys: { ...canvasKeys, noRepeat: true } },
  toggleMinimap: { title: 'Toggle Minimap', key: key('m', { command: true, shift: true }), menu: { bar: 'view', group: 'panes' } },
  // Control+Space is safe while typing; Shift+Space used to swallow ordinary spaces.
  // Ctrl+Space is Monaco's suggest and a shell's NUL.
  toggleTool: { title: 'Toggle Select / Hand Tool', key: key(' ', { control: true }), keys: { noRepeat: true, yieldToText: true, yieldToKeyboardOwner: true } },
  selectTool: { title: 'Select Tool', key: key('1', { command: true, option: true }) },
  handTool: { title: 'Hand Tool', key: key('2', { command: true, option: true }) },
  openWorktreeMenu: { title: 'Parallel Worktrees', key: key('w', { command: true, option: true }), keys: { noRepeat: true } },
  openSkillsMenu: { title: 'Skills', icon: 'puzzle', key: key('s', { command: true, option: true }), keys: { noRepeat: true } },
  toggleCanvasToolbar: { title: 'Expand / Collapse Canvas Toolbar', key: key('b', { command: true, option: true }), keys: { noRepeat: true } },
  toggleKeepAwake: { title: 'Toggle Keep Awake', key: key('k', { command: true, option: true }), keys: { noRepeat: true } },
})

interface ActiveCanvas {
  workspaceId: string
  canvasId: string
  store: CanvasViewStore
}

/** The canvas a request names (its context menu), else the window's active
 *  one. */
function activeCanvas(context: ActionContext = { workspaceId: useUIStore.getState().selectedWorkspaceId }): ActiveCanvas | null {
  const { workspaceId } = context
  if (!workspaceId) return null
  const canvasId = context.canvasId ?? activeCanvasId(workspaceId)
  const store = canvasId ? canvasViewFor(workspaceId, canvasId) : null
  return canvasId && store ? { workspaceId, canvasId, store } : null
}

const canvasPanelIdOf = (canvas: ActiveCanvas): string | null => {
  const doc = documentStoreFor(canvas.workspaceId)?.getSnapshot()
  return doc ? canvasPanelOf(doc, canvas.canvasId)?.id ?? null : null
}

/** An action on the active canvas's view store; hidden without a canvas. */
function onCanvas(run: (canvas: ActiveCanvas, context: ActionContext) => void | Promise<void>): ActionBinding {
  return {
    run: (context) => {
      const canvas = activeCanvas(context)
      if (canvas) return run(canvas, context)
    },
    enabled: (context) => !!activeCanvas(context),
  }
}

function toolbar(action: CanvasToolbarAction): ActionBinding {
  return onCanvas((canvas) => {
    const panelId = canvasPanelIdOf(canvas)
    if (panelId) requestCanvasToolbarAction(action, panelId)
  })
}

const navigate = (dir: 'up' | 'down' | 'left' | 'right'): ActionBinding => onCanvas((canvas) => {
  // Release the source surface so jumps chain and Enter activates.
  ;(document.activeElement as HTMLElement | null)?.blur?.()
  const panelId = canvasPanelIdOf(canvas)
  if (panelId) focusPanel(canvas.workspaceId, panelId)
  canvas.store.getState().navigateSelect(dir)
})

const pan = (dir: 'up' | 'down' | 'left' | 'right'): ActionBinding =>
  onCanvas((canvas) => canvas.store.getState().panViewport(dir))

/** The shown panel of the canvas's focused node. */
function focusedNodePanel(canvas: ActiveCanvas): string | null {
  const state = canvas.store.getState()
  const nodeId = focusedNodeId(state)
  const node = nodeId ? state.nodes[nodeId] : undefined
  if (!node) return null
  return dockLeaf(node.dock, clientStateFor(canvas.workspaceId)?.getSnapshot().activeTabs) ?? null
}

/** Of the shown workspace's machine; this one while none is shown. */
const powerOf = (workspaceId: string | null) => tryMachineFor(workspaceId ? machineOf(workspaceId) : THIS_MACHINE)?.power

async function toggleKeepAwake(workspaceId: string | null): Promise<void> {
  const power = powerOf(workspaceId)
  if (!power) return
  const state = await power.get()
  await power.set({ duration: state.requested ? false : null })
}

const setTool = (tool: 'select' | 'hand') => () => useCanvasUi.getState().setActiveTool(tool)

export function canvasActionBindings(): { [K in keyof typeof CANVAS_ACTIONS]: ActionBinding } {
  return {
    zoomIn: onCanvas(({ store }) => { const s = store.getState(); s.moveCamera({ zoom: s.cameraHeading().zoom + ZOOM_STEP }) }),
    zoomOut: onCanvas(({ store }) => { const s = store.getState(); s.moveCamera({ zoom: s.cameraHeading().zoom - ZOOM_STEP }) }),
    zoomReset: onCanvas(({ store }) => store.getState().moveCamera({ zoom: 1 })),
    zoomToFit: onCanvas(({ store }) => store.getState().zoomToFit()),
    zoomToSelection: onCanvas(({ store }) => store.getState().zoomToSelection()),
    newNote: onCanvas((c, { point }) => { addCanvasNote(c.workspaceId, c.canvasId, c.store, point) }),
    newArea: onCanvas((c, { point }) => { addCanvasArea(c.workspaceId, c.canvasId, c.store, point) }),
    focusNext: onCanvas(({ store }) => { const s = store.getState(); const next = s.nextNode(); if (next) s.focusAndCenter(next) }),
    focusPrevious: onCanvas(({ store }) => { const s = store.getState(); const prev = s.previousNode(); if (prev) s.focusAndCenter(prev) }),
    autoLayout: onCanvas(({ store }) => store.getState().autoLayout()),
    tidyGrid: onCanvas(({ store }) => store.getState().tidyGridSelected()),
    navigateUp: navigate('up'),
    navigateDown: navigate('down'),
    navigateLeft: navigate('left'),
    navigateRight: navigate('right'),
    panUp: pan('up'),
    panDown: pan('down'),
    panLeft: pan('left'),
    panRight: pan('right'),
    deleteNode: onCanvas(async (canvas) => {
      const panelId = focusedNodePanel(canvas)
      if (panelId) await closePanel(canvas.workspaceId, panelId)
    }),
    selectAllNodes: onCanvas(({ store }) => store.getState().selectAll()),
    deleteSelection: {
      run: (context) => { void activeCanvas(context)?.store.getState().deleteSelection() },
      enabled: (context) => {
        const canvas = activeCanvas(context)
        return !!canvas && selectionSize(canvas.store.getState()) > 0
      },
    },
    toggleMinimap: onCanvas(({ canvasId }) => useCanvasUi.getState().toggleMinimap(canvasId)),
    toggleTool: { run: () => { const ui = useCanvasUi.getState(); ui.setActiveTool(ui.activeTool === 'hand' ? 'select' : 'hand') } },
    selectTool: { run: setTool('select') },
    handTool: { run: setTool('hand') },
    openWorktreeMenu: toolbar('openWorktreeMenu'),
    openSkillsMenu: toolbar('openSkillsMenu'),
    toggleCanvasToolbar: toolbar('toggleCanvasToolbar'),
    toggleKeepAwake: {
      run: ({ workspaceId }) => toggleKeepAwake(workspaceId),
      enabled: ({ workspaceId }) => !!powerOf(workspaceId),
    },
  }
}

const plain = (e: KeyboardEvent) => !e.metaKey && !e.ctrlKey && !e.altKey && !e.shiftKey

/** Focus is in a list that handles its own keys. */
const ownKeys = () => !!(document.activeElement as HTMLElement | null)?.closest('[data-keynav], [data-sidebar-keynav]')

/** Focus is on a control Space presses (a button, a checkbox, a link, a tab). */
function controlFocused(): boolean {
  const el = document.activeElement as HTMLElement | null
  return !!el && el !== document.body && !!el.closest(
    'button, a[href], input, select, textarea, summary, [contenteditable=""], [contenteditable="true"], [role="button"], [role="checkbox"], [role="switch"], [role="radio"], [role="tab"], [role="menuitem"], [role="option"], [role="link"]',
  )
}

/** Raw canvas keys (Space for the hand tool, Escape, Enter); the rest are
 *  actions. Returns true when handled. */
export function handleCanvasKey(e: KeyboardEvent, ctx: KeyContext): boolean {
  if (ctx.overlayOpen || ctx.keyboardOwned) return false
  if (e.code === 'Space' && plain(e)) {
    if (ctx.textSurface || controlFocused()) return false
    if (!e.repeat) setTool(useCanvasUi.getState().activeTool === 'hand' ? 'select' : 'hand')()
    return true
  }
  if (e.key === 'Escape') {
    if (ctx.textSurface) return false
    activeCanvas()?.store.getState().clearSelection()
    if (useCanvasUi.getState().activeTool !== 'select') setTool('select')()
    // Escape may close other things too; do not stop it.
    return false
  }
  if (ctx.textSurface || ownKeys()) return false
  const canvas = activeCanvas()
  if (!canvas) return false
  const state = canvas.store.getState()
  const item = soleSelectedItem(state)
  if (e.key === 'Enter' && plain(e) && item) return editItem(item)
  if (e.key === 'Enter' && plain(e) && selectionSize(state) === 1) {
    const id = state.selection[0]
    if (id === focusedNodeId(state) || !state.nodes[id]) return false
    state.focusNode(id)
    return true
  }
  return false
}

export function registerCanvasActions(): () => void {
  const offActions = registerActions(CANVAS_ACTIONS, canvasActionBindings())
  const offKeys = registerKeyHandler(handleCanvasKey)
  return () => { offActions(); offKeys() }
}
