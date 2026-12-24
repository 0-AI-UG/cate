// Client state of one workspace: what this client shows and
// where its attention is. Viewports are remembered on this device; other state
// is held in memory. Never sent to the runtime, except
// the viewed and focused panel, which presence reports.

import type { CanvasId, CanvasItemRef, NodeId, PanelId, StackId, WindowId } from '@workspace/document/contract'

export interface Viewport {
  x: number
  y: number
  zoom: number
}

/** Something a panel view should do once when it next looks (reveal a line,
 *  focus the input). Taken, not read. */
export interface Intent {
  id: number
  panelId: PanelId
  kind: string
  data?: unknown
}

/** What is selected on a canvas: nodes and items, together. `active` is the
 *  node that holds attention (the focused node); null while the selection is
 *  only rings. */
export interface CanvasSelection {
  nodes: readonly NodeId[]
  items: readonly CanvasItemRef[]
  active: NodeId | null
}

export interface ClientState {
  /** Which tab each stack shows. A stack without an entry shows its first. */
  activeTabs: Readonly<Record<StackId, PanelId>>
  focusedPanelId: PanelId | null
  /** Increases on every focus call, so re-focusing the same panel is visible. */
  focusEpoch: number
  /** The panel a pointer over a link to it shows for now, without focus
   *  (client/host's peekPanel). */
  peekedPanelId: PanelId | null
  /** The panels this client shows (presence). */
  viewing: readonly PanelId[]
  selection: Readonly<Record<CanvasId, CanvasSelection>>
  viewports: Readonly<Record<CanvasId, Viewport>>
  /** Maximize: the stack this client shows alone in a window. An id that
   *  no longer exists shows the layout as it is. */
  maximizedStacks: Readonly<Record<WindowId, StackId>>
  /** What this client shows of each panel (the browser tab it shows, the
   *  review files it collapsed), by panel and name. */
  panelViews: Readonly<Record<PanelId, Readonly<Record<string, unknown>>>>
  intents: readonly Intent[]
}

export interface ClientStateStore {
  getSnapshot(): ClientState
  subscribe(listener: () => void): () => void
  setActiveTab(stackId: StackId, panelId: PanelId): void
  focus(panelId: PanelId | null): void
  peek(panelId: PanelId | null): void
  setViewing(panelIds: readonly PanelId[]): void
  setSelection(canvasId: CanvasId, selection: CanvasSelection): void
  setViewport(canvasId: CanvasId, viewport: Viewport): void
  /** Null restores. */
  setMaximizedStack(windowId: WindowId, stackId: StackId | null): void
  /** Keep live panel state and at most 200 removed panels for undo. */
  retainPanelViews(panelIds: ReadonlySet<PanelId>): void
  setPanelView(panelId: PanelId, key: string, value: unknown): void
  /** Queues an intent; returns its id. */
  pushIntent(intent: Omit<Intent, 'id'>): number
  /** Removes and returns the panel's queued intents. */
  takeIntents(panelId: PanelId): Intent[]
}

function withEntry<K extends string, V>(map: Readonly<Record<K, V>>, key: K, value: V | null): Record<K, V> {
  const { [key]: _old, ...rest } = map
  return (value === null ? rest : { ...rest, [key]: value }) as Record<K, V>
}

export function createClientStateStore(viewports: ClientState['viewports'] = {}): ClientStateStore {
  let state: ClientState = {
    activeTabs: {},
    focusedPanelId: null,
    focusEpoch: 0,
    peekedPanelId: null,
    viewing: [],
    selection: {},
    viewports,
    maximizedStacks: {},
    panelViews: {},
    intents: [],
  }
  let livePanels: ReadonlySet<PanelId> | null = null
  const retainViews = (views: ClientState['panelViews']): ClientState['panelViews'] => {
    const live = livePanels
    if (!live) return views
    const removed = Object.keys(views).filter((id) => !live.has(id))
    if (removed.length <= 200) return views
    const evict = new Set(removed.slice(0, removed.length - 200))
    return Object.fromEntries(Object.entries(views).filter(([id]) => !evict.has(id)))
  }
  let nextIntent = 1
  const listeners = new Set<() => void>()

  const update = (patch: Partial<ClientState>) => {
    state = { ...state, ...patch }
    for (const listener of [...listeners]) {
      try { listener() } catch { /* isolate listeners */ }
    }
  }

  return {
    getSnapshot: () => state,
    subscribe(listener) {
      listeners.add(listener)
      return () => { listeners.delete(listener) }
    },
    setActiveTab(stackId, panelId) {
      if (state.activeTabs[stackId] === panelId) return
      update({ activeTabs: { ...state.activeTabs, [stackId]: panelId } })
    },
    focus(panelId) {
      update({ focusedPanelId: panelId, focusEpoch: state.focusEpoch + 1 })
    },
    peek(panelId) {
      if (state.peekedPanelId !== panelId) update({ peekedPanelId: panelId })
    },
    setViewing(panelIds) {
      if (panelIds.length === state.viewing.length && panelIds.every((id, i) => id === state.viewing[i])) return
      update({ viewing: [...panelIds] })
    },
    setSelection(canvasId, selection) {
      update({ selection: { ...state.selection, [canvasId]: { nodes: [...selection.nodes], items: [...selection.items], active: selection.active } } })
    },
    setViewport(canvasId, viewport) {
      update({ viewports: { ...state.viewports, [canvasId]: { ...viewport } } })
    },
    setMaximizedStack(windowId, stackId) {
      if ((state.maximizedStacks[windowId] ?? null) === stackId) return
      update({ maximizedStacks: withEntry(state.maximizedStacks, windowId, stackId) })
    },
    retainPanelViews(panelIds) {
      livePanels = panelIds
      const panelViews = retainViews(state.panelViews)
      if (panelViews !== state.panelViews) update({ panelViews })
    },
    setPanelView(panelId, key, value) {
      const view = state.panelViews[panelId]
      if (view && Object.is(view[key], value)) return
      update({ panelViews: retainViews({ ...state.panelViews, [panelId]: { ...view, [key]: value } }) })
    },
    pushIntent(intent) {
      const id = nextIntent++
      update({ intents: [...state.intents, { ...intent, id }] })
      return id
    },
    takeIntents(panelId) {
      const taken = state.intents.filter((i) => i.panelId === panelId)
      if (taken.length > 0) update({ intents: state.intents.filter((i) => i.panelId !== panelId) })
      return taken
    },
  }
}
