// The client view of one canvas: the document's nodes
// with this client's z-order, pins, animation state and gesture previews laid
// over them, plus viewport, zoom, selection, snap guides, the marquee and the
// pending panel target. The selection is client state's (one per canvas):
// `selection`, `selectedItems` and `selectionActive` are its copy here, for
// selectors, and every change writes it there first. Only moves, resizes and arrangement reach the
// document, each as one `setNodeRects` op when the gesture ends; everything
// else here is client state and never leaves this client.
//
// `nodes` keeps its identity across pan and zoom frames and every node object
// keeps its identity until that node changes, so selectors and memoised node
// views skip work.

import { createStore, type StoreApi } from 'zustand/vanilla'
import {
  autoLayout as autoLayoutRects,
  bestSpot,
  boundingRect,
  canvasToView as canvasToViewPoint,
  newNodeRect,
  findNodeInDirection,
  grownRegions,
  nudgeToFree,
  originCentredOn,
  planPlacement,
  sameRect,
  type Box,
  snapToGrid,
  stackRects,
  tidyGridRects,
  viewToCanvas as viewToCanvasPoint,
  type CanvasSpace,
  type Direction,
  type NodeRect,
  type PlacementCandidate,
  type PlacementPlan,
  type Point,
  type Rect,
  type RegionGrowth,
  type Size,
} from '@workspace/canvas/contract'
import type { CanvasItemRef, CanvasModel, CanvasThings } from '@workspace/document/contract'
import {
  canvasItems,
  canvasSpace,
  dockPanels,
  growthChanges,
  isRegionKind,
  itemsOf,
  ITEM_SIZE,
  moveChanges,
  placementContext,
  withoutHoldings,
  type DocBatch,
  type DocChange,
  type DockNode,
  type NodeId,
  type PanelId,
  type PanelType,
  type PlacementContext,
  type PlacementOrigin,
  type PlacementSubject,
  type PlaceTarget,
  type RelationEnd,
  type WorkspaceDocument,
} from '@workspace/document/contract'
import type { CanvasSelection, ClientState, Viewport } from '@client/document'
import { clampZoom, PAN_STEP, ZOOM_DEFAULT, ZOOM_MAX, ZOOM_MIN } from './constants'
import { panelDefaultSize } from './ports'
import { focusedNodeId, isSelected, sameItem, withLead } from './selection'
import { canMoveNode } from './rules'
import { releaseCanvasFocus } from './focus'
import type { Emphasis, LayeredEmphasis } from './emphasis'
import { cameraOf, cameraSettled, shotOf, stepCamera, STILL, type Camera, type CameraMotion, type Shot } from './parts/camera'
import { createAreaAt, dockLeaf, removeFromCanvas } from '@client/host'
import { suggestArea, suggestLinks } from '@workspace/relations/contract'
import { connect, relationRoleOf, relationsEnabled } from '../../../workspace/relations'

// --- State ---------------------------------------------------------------------

export type { PlacementOrigin, PlacementSubject }

export type NodeAnimation = 'entering' | 'exiting' | 'idle'

/** A canvas node as this client shows it. `rect`, `origin` and `size` are the
 *  same objects (`origin === rect.origin`), so a ViewNode is also a `Box`. */
export interface ViewNode {
  id: NodeId
  rect: Rect
  origin: Point
  size: Size
  dock: DockNode
  /** Stacking order on this client; higher is in front. */
  zOrder: number
  /** Position in the document's record order (creation order). */
  creationIndex: number
  /** Locked on this client: no drag, no resize. */
  isLocked: boolean
  animationState: NodeAnimation
}

export interface SnapGuideLine {
  axis: 'x' | 'y'
  position: number
  type: 'edge' | 'center'
}

export interface Marquee {
  startX: number
  startY: number
  currentX: number
  currentY: number
}

export type PlacementAvailability = 'new' | 'existing' | 'both'

export interface PlacementSuggestion {
  links: RelationEnd[]
  area: Rect | null
}

export type PlacementChoice =
  | { kind: 'new'; point: Point; size: Size }
  | { kind: 'existing'; panelId: PanelId }

export interface PlacementRequest {
  /** A record the caller already created; a new spot is handed to `place`. */
  panelId?: PanelId
  place?: (point: Point, size: Size) => string | null
  subject: PlacementSubject
  /** What it belongs to, until the person focuses another panel; without one,
   *  what is selected. */
  from?: PlacementOrigin
  availability: PlacementAvailability
  existing: { panelId: PanelId; title: string }[]
  onSelected?: (choice: PlacementChoice) => void
  onCancelled: () => void
  size?: Size
  /** The person picks among spots when there is a choice (default true);
   *  off, a new panel goes to the next free spot. */
  pick?: boolean
}

/** A camera position to come back to: the target of a move under way, or,
 *  with none, the camera exactly as it is (which needs no view size). */
export type CameraPlace = { shot: Shot } | { camera: Camera }

/** What a placement is of, and what that belongs to. */
type PlacementTarget = Pick<PlacementRequest, 'subject' | 'from'>

export interface PendingPlacement {
  panelId?: PanelId
  place?: PlacementRequest['place']
  subject: PlacementSubject
  from?: PlacementOrigin
  availability: PlacementAvailability
  candidates: PlacementCandidate[]
  /** What Cate would connect it to and put around it at the spot pointed at,
   *  and which of the two the person took. */
  suggested: PlacementSuggestion
  accepted: { links: boolean; area: boolean }
  existing: { panelId: PanelId; nodeId: NodeId; title: string }[]
  hoveredIndex: number | null
  freeArmed: boolean
  freeGhost: { point: Point; size: Size } | null
  size: Size
  /** Where the camera was heading when the request began. */
  prev: CameraPlace
  onSelected?: (choice: PlacementChoice) => void
  onCancelled: () => void
}

export interface CanvasViewState {
  readonly workspaceId: string
  readonly canvasId: string
  nodes: Record<NodeId, ViewNode>
  viewportOffset: Point
  zoomLevel: number
  /** The camera is on its way somewhere by itself (`moveCamera`). Work that can
   *  wait does, so every frame of the move is on time. */
  gliding: boolean
  containerSize: Size
  /** The selected nodes in order, lead last, and the items selected with them
   *  (selection.ts): the client state's selection of this canvas, read here. */
  selection: NodeId[]
  selectedItems: CanvasItemRef[]
  selectionActive: boolean
  /** Increases on every activation, so re-focusing the same node is visible. */
  focusEpoch: number
  /** Each node's active-tab worktree, published by the node view. */
  nodeActiveWorktreeId: Record<NodeId, string | null>
  snapGuides: { lines: SnapGuideLine[] }
  /** Keyboard movement (Cmd+Arrow, Shift+Arrow) holds off auto-focus. */
  suppressAutoFocus: boolean
  pendingPlacement: PendingPlacement | null
  marquee: Marquee | null
  /** Rects of a gesture in progress, sent as one op when it ends. */
  preview: Record<NodeId, Rect>
  /** Nodes and items other layers emphasise, by layer (emphasis.ts). */
  emphasis: LayeredEmphasis
}

export interface CanvasViewActions {
  // Viewport. Every automatic camera move (reveal, peek, focus, keyboard
  // navigation, zoom buttons, fit, a panel target) is a `moveCamera`; the
  // person's own gestures set the camera directly, which ends any move.
  /** Moves the camera to `to` (a missing field keeps where the camera is
   *  heading). A move under way bends towards the new target; a view with
   *  no size yet lands it at once when it gets one. */
  moveCamera(to: { center?: Point; zoom?: number }, options?: { instant?: boolean }): void
  /** Where the camera is heading: the target of a move under way, else
   *  where it is. */
  cameraHeading(): Shot
  /** Ends a move under way where it is. */
  stopCamera(): void
  setZoom(level: number): void
  setViewportOffset(offset: Point): void
  setZoomAndOffset(zoom: number, offset: Point): void
  /** The view's size; zero while the canvas is not on screen. */
  setContainerSize(size: Size): void
  canvasToView(point: Point): Point
  viewToCanvas(point: Point): Point
  viewFrame(nodeId: NodeId): Rect | null
  zoomToFit(): void
  /** Frames what is selected, else everything. */
  zoomToSelection(): void

  // Geometry: previews apply locally each frame; commit sends one op.
  moveNode(nodeId: NodeId, origin: Point): void
  resizeNode(nodeId: NodeId, size: Size, origin?: Point): void
  previewRects(rects: readonly NodeRect[]): void
  clearPreview(): void
  /** Sends the previewed rects as one `setNodeRects` op. */
  commitPreview(): void
  /** Sends rects as one `setNodeRects` op (drops, arrangement). */
  setNodeRects(rects: readonly NodeRect[]): boolean

  // Focus, stacking, pins
  focusNode(nodeId: NodeId): void
  unfocus(): void
  /** Focuses a node and glides the viewport to centre it; a peek in progress
   *  stays where it went. */
  focusAndCenter(nodeId: NodeId): void
  /** A node shown for the moment (client/host's peekPanel): emphasised, and
   *  the viewport glides to centre it; null glides back to where the first
   *  peek started (`instant`: without the glide). */
  peek(nodeId: NodeId | null, options?: { instant?: boolean }): void
  moveToFront(nodeId: NodeId): void
  moveToBack(nodeId: NodeId): void
  toggleLock(nodeId: NodeId): void
  /** Marks `ids` (a node's id, an item's `itemKey`, the
   *  `relationEndKey` of an area's port) with `kind` for the layer
   *  `source`; none clears it. */
  setEmphasis(source: string, kind: Emphasis, ids: readonly string[]): void
  setNodeAnimationState(nodeId: NodeId, state: NodeAnimation): void
  /** Drops a node whose exit animation finished. */
  finalizeRemoveNode(nodeId: NodeId): void
  setNodeActiveWorktree(nodeId: NodeId, worktreeId: string | null): void
  nodeForPanel(panelId: PanelId): NodeId | null
  sortedNodesByCreationOrder(): ViewNode[]
  nextNode(): NodeId | null
  previousNode(): NodeId | null

  // Selection and overlays
  /** Selects nodes and items, in place of the selection or added to it. */
  select(things: CanvasThings, additive?: boolean): void
  selectNodes(ids: readonly NodeId[], additive?: boolean): void
  selectItem(item: CanvasItemRef): void
  clearSelection(): void
  selectAll(): void
  toggleNodeSelection(nodeId: NodeId): void
  toggleItemSelection(item: CanvasItemRef): void
  /** The rects of what is selected. */
  selectedRects(): Rect[]
  /** Closes every panel of the selected nodes, through the host's confirms,
   *  and takes the selected items off the canvas. */
  deleteSelection(): Promise<void>
  setSnapGuides(guides: { lines: SnapGuideLine[] }): void
  clearSnapGuides(): void
  setMarquee(marquee: Marquee | null): void

  // Keyboard navigation
  navigateDirection(dir: Direction): void
  navigateSelect(dir: Direction): void
  panViewport(dir: Direction): void

  // Arrangement: one op each. An area takes what it holds along.
  autoLayout(): void
  stackSelected(axis: 'row' | 'column', gap?: number): void
  tidyGridSelected(gap?: number): void

  // Placement on this canvas
  /** A canvas target for a new node of `size`: at `position` when free (or
   *  exactly there with `exact`), else the free spot next to the focus. */
  placeTarget(size: Size, options?: { position?: Point; exact?: boolean }): Extract<PlaceTarget, { to: 'canvas' }>
  /** Moves a panel onto this canvas as a new node with one `placePanel`.
   *  Returns the node id, or null when the op failed. */
  placePanel(panelId: PanelId, options?: { size?: Size; position?: Point; exact?: boolean; focus?: boolean }): NodeId | null

  // Interactive panel target
  setPlacementPointer(point: Point | null): void
  refreshPlacement(options?: { retarget?: boolean }): void
  setFreeArmed(armed: boolean): void
  updatePlacementCursor(point: Point): void
  commitFreePlacement(point: Point): string | null
  setPlacementHover(index: number | null): void
  /** Takes a suggestion, or leaves it again. */
  toggleSuggestion(what: 'links' | 'area'): void
  beginPlacement(request: PlacementRequest): boolean
  pickPlacementSpot(index: number): string | null
  pickExistingPanel(panelId: PanelId): void
  cancelPlacement(): void

  dispose(): void
}

export type CanvasView = CanvasViewState & CanvasViewActions
export type CanvasViewStore = StoreApi<CanvasView>

// --- Dependencies ---------------------------------------------------------------

/** The part of a client document store the view uses (`DocumentStore`
 *  satisfies it). */
export interface CanvasDocumentSource {
  getSnapshot(): WorkspaceDocument
  subscribe(listener: () => void): () => void
  propose(change: DocChange | DocBatch): { ok: boolean }
}

/** The part of the client state store the view reads and writes. */
export interface CanvasClientStateSink {
  getSnapshot(): ClientState
  subscribe(listener: () => void): () => void
  focus(panelId: PanelId | null): void
  setSelection(canvasId: string, selection: CanvasSelection): void
  setViewport(canvasId: string, viewport: Viewport): void
}

export interface CanvasViewOptions {
  workspaceId: string
  canvasId: string
  document: CanvasDocumentSource
  clientState?: CanvasClientStateSink | null
  /** Node enter/exit animations. Off under e2e, where hidden windows
   *  throttle rAF and a stalled enter animation would skew hit-testing. */
  animate?: boolean
  newId?: () => string
}

// --- Helpers --------------------------------------------------------------------

function viewNode(id: NodeId, rect: Rect, dock: DockNode, zOrder: number, creationIndex: number, isLocked: boolean, animationState: NodeAnimation): ViewNode {
  return { id, rect, origin: rect.origin, size: rect.size, dock, zOrder, creationIndex, isLocked, animationState }
}

function fitRects(rects: readonly Rect[], container: Size, padding: number, maxZoom: number, capAt?: number): { zoom: number; offset: Point } | null {
  const bounds = boundingRect(rects)
  if (!bounds || container.width <= 0 || container.height <= 0) return null
  const width = bounds.size.width + padding * 2
  const height = bounds.size.height + padding * 2
  let fit = Math.min(container.width / width, container.height / height)
  if (capAt !== undefined) fit = Math.min(fit, capAt)
  const zoom = Math.min(Math.max(fit, ZOOM_MIN), maxZoom)
  return {
    zoom,
    offset: {
      x: (container.width - width * zoom) / 2 - (bounds.origin.x - padding) * zoom,
      y: (container.height - height * zoom) / 2 - (bounds.origin.y - padding) * zoom,
    },
  }
}

const EXIT_KEEP_MS = 200
const NO_NODES: NodeId[] = []
const NO_ITEMS: CanvasItemRef[] = []
type SelectionFields = Pick<CanvasViewState, 'selection' | 'selectedItems' | 'selectionActive'>

/** The view's selection fields for a client state selection: `active` is
 *  the lead while the selection is active. */
function selectionFields(selection: CanvasSelection | undefined): SelectionFields {
  const selectedItems = selection?.items.length ? [...selection.items] : NO_ITEMS
  if (!selection || selection.nodes.length === 0) return { selection: NO_NODES, selectedItems, selectionActive: false }
  const nodes = selection.active ? withLead(selection.nodes, selection.active) : [...selection.nodes]
  return { selection: nodes, selectedItems, selectionActive: !!selection.active }
}

const sameNodes = (a: readonly NodeId[], b: readonly NodeId[]) => a.length === b.length && a.every((id, i) => id === b[i])
const sameItems = (a: readonly CanvasItemRef[], b: readonly CanvasItemRef[]) => a.length === b.length && a.every((item, i) => sameItem(item, b[i]))
// Each viewport copy saves the device's workspace views and re-renders every
// reader (terminals rescale their font), so copy it once a gesture settles.
const VIEWPORT_MIRROR_MS = 250

// --- Factory ----------------------------------------------------------------------

export function createCanvasView(options: CanvasViewOptions): CanvasViewStore {
  const { workspaceId, canvasId, document } = options
  const clientState = options.clientState ?? null
  const animate = options.animate ?? true
  const newId = options.newId ?? (() => globalThis.crypto.randomUUID())

  // Client-only bookkeeping, outside the reactive state.
  const zOrders = new Map<NodeId, number>()
  let nextZOrder = 0
  const locked = new Set<NodeId>()
  let lastCanvas: CanvasModel | undefined
  let lastPanels: WorkspaceDocument['panels'] | undefined
  let synced = false
  // The camera move under way (parts/camera.ts): its target and velocity.
  let cameraRaf = 0
  let cameraTarget: Shot | null = null
  let cameraVelocity: CameraMotion['velocity'] = { ...STILL }
  /** A move asked for while the view had no size: it lands when it has one. */
  let parkedShot: Shot | null = null
  /** The view's last size on screen, for a heading while it is hidden. */
  let lastSize: Size = { width: 0, height: 0 }
  /** Where the camera was heading before a peek moved it. */
  let peekOrigin: CameraPlace | null = null
  let pointer: Point | null = null
  let syncDocument: () => void = () => {}

  // The selection lives in the client state; without one (a bare view in
  // tests) it lives here. `writing` keeps a write's own echo from re-entering.
  let ownSelection: CanvasSelection | undefined
  let writing = false
  const readSelection = (): CanvasSelection | undefined =>
    clientState ? clientState.getSnapshot().selection[canvasId] : ownSelection
  /** Writes the selection where it lives; returns the view's fields for it,
   *  for the caller's `set`. */
  const writeSelection = (nodes: readonly NodeId[], active: boolean, items: readonly CanvasItemRef[] = []): SelectionFields => {
    const next: CanvasSelection = { nodes: [...nodes], items: [...items], active: active && nodes.length > 0 ? nodes[nodes.length - 1] : null }
    if (clientState) {
      writing = true
      try { clientState.setSelection(canvasId, next) } finally { writing = false }
    } else {
      ownSelection = next
    }
    return selectionFields(readSelection())
  }

  const endMove = () => {
    if (cameraRaf) cancelAnimationFrame(cameraRaf)
    cameraRaf = 0
    cameraTarget = null
    cameraVelocity = { ...STILL }
    parkedShot = null
  }
  const stopCamera = () => {
    endMove()
    if (store.getState().gliding) store.setState({ gliding: false })
  }
  const cameraFields = (camera: Camera): Pick<CanvasViewState, 'zoomLevel' | 'viewportOffset'> =>
    ({ zoomLevel: camera.zoom, viewportOffset: camera.offset })

  const initialViewport = clientState?.getSnapshot().viewports[canvasId]

  const store = createStore<CanvasView>()((set, get) => {
    // Rebuild `nodes` from the document, the preview and client bookkeeping,
    // reusing every node object that did not change.
    const derive = (doc: WorkspaceDocument, preview: Record<NodeId, Rect>): Partial<CanvasViewState> | null => {
      const state = get()
      const canvas = doc.canvases[canvasId]
      const prev = state.nodes
      const next: Record<NodeId, ViewNode> = {}
      let changed = false
      let index = 0
      for (const [id, node] of Object.entries(canvas?.nodes ?? {})) {
        let z = zOrders.get(id)
        if (z === undefined) {
          z = nextZOrder++
          zOrders.set(id, z)
        }
        const rect = preview[id] ?? node.rect
        const old = prev[id]
        const animation: NodeAnimation = old
          ? (old.animationState === 'exiting' ? 'idle' : old.animationState)
          : (synced && animate ? 'entering' : 'idle')
        const isLocked = locked.has(id)
        if (
          old && old.dock === node.dock && old.zOrder === z && old.creationIndex === index
          && old.isLocked === isLocked && old.animationState === animation
          && (old.rect === rect || sameRect(old.rect, rect))
        ) {
          next[id] = old
        } else {
          next[id] = viewNode(id, rect, node.dock, z, index, isLocked, animation)
          changed = true
        }
        index++
      }
      // A node whose panels were closed plays its exit; one whose panels moved
      // elsewhere (dragged into another node) goes at once.
      for (const [id, old] of Object.entries(prev)) {
        if (next[id]) continue
        const closed = animate && dockPanels(old.dock).every((panelId) => !doc.panels[panelId])
        if (closed) {
          next[id] = old.animationState === 'exiting' ? old : { ...old, animationState: 'exiting' }
          if (old.animationState !== 'exiting') {
            changed = true
            setTimeout(() => get().finalizeRemoveNode(id), EXIT_KEEP_MS)
          }
        } else {
          zOrders.delete(id)
          locked.delete(id)
          changed = true
        }
      }
      const items = state.selectedItems.filter(({ kind, id }) => canvas && itemsOf(canvas, kind)[id])
      const itemsGone = items.length < state.selectedItems.length
      if (!changed && !itemsGone) return null
      const patch: Partial<CanvasViewState> = changed ? { nodes: next } : {}
      const live = (id: NodeId) => !!next[id] && next[id].animationState !== 'exiting'
      if (itemsGone || state.selection.some((id) => !live(id))) {
        const wasActive = focusedNodeId(state)
        Object.assign(patch, writeSelection(state.selection.filter(live), !!wasActive && live(wasActive), items))
      }
      return patch
    }

    syncDocument = () => {
      const doc = document.getSnapshot()
      const canvas = doc.canvases[canvasId]
      if (synced && canvas === lastCanvas && doc.panels === lastPanels) return
      lastCanvas = canvas
      lastPanels = doc.panels
      const patch = derive(doc, get().preview)
      synced = true
      if (patch) set(patch)
    }
    const sync = () => syncDocument()

    const setPreview = (preview: Record<NodeId, Rect>) => {
      const patch = derive(document.getSnapshot(), preview)
      set({ ...(patch ?? {}), preview })
    }

    const propose = (change: DocChange): boolean => {
      const ok = document.propose(change).ok
      sync()
      return ok
    }

    const activePanelOf = (nodeId: NodeId): PanelId | null => {
      const node = get().nodes[nodeId]
      if (!node) return null
      return dockLeaf(node.dock, clientState?.getSnapshot().activeTabs)
    }

    const raise = (nodeId: NodeId): Partial<CanvasViewState> | null => {
      const node = get().nodes[nodeId]
      if (!node) return null
      const z = nextZOrder++
      zOrders.set(nodeId, z)
      return { nodes: { ...get().nodes, [nodeId]: { ...node, zOrder: z } } }
    }

    // --- Camera ---
    const onScreen = (): boolean => get().containerSize.width > 0 && get().containerSize.height > 0
    const shotNow = (): Shot => {
      const s = get()
      return shotOf({ zoom: s.zoomLevel, offset: s.viewportOffset }, onScreen() ? s.containerSize : lastSize)
    }
    const heading = (): Shot => cameraTarget ?? parkedShot ?? shotNow()
    const here = (): CameraPlace => {
      const target = cameraTarget ?? parkedShot
      if (target) return { shot: target }
      const s = get()
      return { camera: { zoom: s.zoomLevel, offset: s.viewportOffset } }
    }
    /** The person's own gesture: it sets the camera and ends any move. */
    const jumpCamera = (fields: Partial<CanvasViewState>) => {
      stopCamera()
      set(fields)
    }
    const moveCamera = (to: { center?: Point; zoom?: number }, options?: { instant?: boolean }): void => {
      const from = heading()
      const target: Shot = { center: to.center ?? from.center, zoom: clampZoom(to.zoom ?? from.zoom) }
      if (!onScreen()) {
        stopCamera()
        parkedShot = target
        return
      }
      if (options?.instant || typeof requestAnimationFrame !== 'function') {
        stopCamera()
        set(cameraFields(cameraOf(target, get().containerSize)))
        return
      }
      parkedShot = null
      cameraTarget = target
      if (cameraRaf) return
      set({ gliding: true })
      let lastFrameAt = performance.now()
      const tick = (now: number) => {
        cameraRaf = 0
        const t = cameraTarget
        if (!t) return
        const size = get().containerSize
        const next = stepCamera({ shot: shotNow(), velocity: cameraVelocity }, t, now - lastFrameAt)
        lastFrameAt = now
        if (cameraSettled(next, t, size)) {
          endMove()
          set({ ...cameraFields(cameraOf(t, size)), gliding: false })
          return
        }
        cameraVelocity = next.velocity
        set(cameraFields(cameraOf(next.shot, size)))
        cameraRaf = requestAnimationFrame(tick)
      }
      cameraRaf = requestAnimationFrame(tick)
    }
    /** Back to `place`: an exact camera is set as it is when nothing on
     *  screen would show the move. */
    const goBack = (place: CameraPlace, options?: { instant?: boolean }): void => {
      if ('shot' in place) return moveCamera(place.shot, options)
      if (options?.instant || !onScreen()) return jumpCamera(cameraFields(place.camera))
      moveCamera(shotOf(place.camera, get().containerSize))
    }
    const zoomOfPlace = (place: CameraPlace): number => ('shot' in place ? place.shot.zoom : place.camera.zoom)
    const centerOf = (r: Rect): Point => ({ x: r.origin.x + r.size.width / 2, y: r.origin.y + r.size.height / 2 })
    /** Moves the camera to frame `rects`, at most at `maxZoom`. */
    const frame = (rects: readonly Rect[], padding: number, maxZoom: number): void => {
      const size = get().containerSize
      const fit = fitRects(rects, size, padding, maxZoom)
      if (fit) moveCamera(shotOf(fit, size))
    }

    const liveNodes = (): ViewNode[] => Object.values(get().nodes).filter((n) => n.animationState !== 'exiting')
    const liveBoxes = (): Record<NodeId, ViewNode> => {
      const out: Record<NodeId, ViewNode> = {}
      for (const n of liveNodes()) out[n.id] = n
      return out
    }
    /** What is on the canvas now, for a spot the person points at: the lines do
     *  not count there. */
    const space = (): CanvasSpace => {
      const canvas = document.getSnapshot().canvases[canvasId]
      return canvas ? canvasSpace(canvas, liveBoxes()) : { nodes: liveBoxes(), solids: [], regions: [] }
    }
    const selectedNodes = (): ViewNode[] => {
      const { nodes, selection } = get()
      return selection.flatMap((id) => (nodes[id] && nodes[id].animationState !== 'exiting' ? [nodes[id]] : []))
    }
    const selectedRects = (): Rect[] => {
      const canvas = document.getSnapshot().canvases[canvasId]
      return [
        ...selectedNodes().map((n) => n.rect),
        ...get().selectedItems.flatMap(({ kind, id }) => (canvas && itemsOf(canvas, kind)[id]?.rect) ?? []),
      ]
    }
    /** Selects without activating. Keys go to a selected item only when no
     *  panel of the canvas has them. */
    const selectOnly = (nodes: readonly NodeId[], items: readonly CanvasItemRef[]) => {
      set(writeSelection(nodes, false, items))
      if (items.length > 0 && clientState) releaseCanvasFocus(document.getSnapshot(), canvasId, clientState)
    }
    /** Moves what is selected to where `arrange` puts it, as one op. What a
     *  selected area holds goes with it rather than to a place of its own. */
    const arrangeSelected = (arrange: (boxes: Box[]) => NodeRect[]) => {
      const doc = document.getSnapshot()
      const canvas = doc.canvases[canvasId]
      if (!canvas) return
      const free = withoutHoldings(doc, canvasId, { nodes: selectedNodes().filter(canMoveNode).map((node) => node.id), items: get().selectedItems })
      const all: { things: CanvasThings; rect: Rect }[] = [
        ...free.nodes.map((id) => ({ things: { nodes: [id], items: [] }, rect: canvas.nodes[id].rect })),
        ...free.items.map((item) => ({ things: { nodes: [], items: [item] }, rect: itemsOf(canvas, item.kind)[item.id].rect })),
      ]
      const placed = arrange(all.map(({ rect }, i) => ({ id: String(i), rect })))
      const changes = moveChanges(doc, canvasId, placed.map(({ nodeId: i, rect: to }) => {
        const { things, rect } = all[Number(i)]
        return { things, by: { x: to.origin.x - rect.origin.x, y: to.origin.y - rect.origin.y } }
      }), (id) => canMoveNode(get().nodes[id]))
      if (changes.length > 0) document.propose({ kind: 'batch', changes })
      sync()
    }

    // --- Placement helpers ---
    /** What `target` belongs to: what it comes from, else what is selected. */
    const originsOf = ({ from }: Pick<PlacementRequest, 'from'>): PlacementOrigin[] => from ? [from] : [
      ...get().selectedItems,
      ...selectedNodes().flatMap((node) => activePanelOf(node.id) ?? []).map((id) => ({ kind: 'panel' as const, id })),
    ]
    /** The last context, while nothing it came from changed: one request asks
     *  for it several times. */
    let known: { of: readonly unknown[]; context: PlacementContext } | null = null
    const contextOf = (target: PlacementTarget): PlacementContext => {
      const doc = document.getSnapshot()
      const canvas = doc.canvases[canvasId]
      if (!canvas) return { space: { nodes: liveBoxes(), solids: [], regions: [] }, hints: {} }
      const of = [doc, get().nodes, get().selection, get().selectedItems, target.subject, target.from]
      if (!known || of.some((value, i) => value !== known!.of[i])) known = { of, context: placementContext(doc, canvas, target.subject, originsOf(target), liveBoxes()) }
      return known.context
    }
    const nothing: PlacementSuggestion = { links: [], area: null }
    /** What goes with it at `spot`. Only what is created here can be connected
     *  here (`place`). */
    const suggestAt = ({ subject, from, place }: Pick<PlacementRequest, 'subject' | 'from' | 'place'>, spot: PlacementCandidate | undefined): PlacementSuggestion => {
      const doc = document.getSnapshot()
      const canvas = doc.canvases[canvasId]
      if (!spot || !place || !canvas || subject.kind === 'area' || !relationsEnabled(workspaceId)) return nothing
      const thing = subject.kind === 'panel' ? { kind: subject.kind, type: subject.type as PanelType } : { kind: subject.kind }
      const at = { origin: spot.point, size: spot.size }
      const links = suggestLinks(doc, canvas, relationRoleOf, thing, at, originsOf({ from }))
      return { links, area: suggestArea(doc, canvas, relationRoleOf, at, links) }
    }
    /** Connects what was just placed, and puts the area around it. */
    const takeSuggestions = ({ subject, suggested, accepted }: PendingPlacement, placed: string): void => {
      const panelId = subject.kind === 'panel' ? activePanelOf(placed) : null
      const end: RelationEnd | null = subject.kind === 'panel' ? (panelId ? { kind: 'panel', id: panelId } : null)
        : subject.kind === 'area' ? null : { kind: subject.kind, id: placed }
      if (accepted.links && end) for (const other of suggested.links) connect(workspaceId, other, end)
      if (accepted.area && suggested.area) createAreaAt(workspaceId, canvasId, suggested.area)
    }
    /** Makes the room a spot needs in its area; returns how to take it back. */
    const growArea = (growth: RegionGrowth | undefined): (() => void) => {
      const canvas = document.getSnapshot().canvases[canvasId]
      const changes = canvas ? growthChanges(canvas, growth) : []
      if (changes.length === 0) return () => {}
      const undo = changes.flatMap((change) => change.kind === 'updateArea' ? [{ ...change, patch: { rect: canvas.areas[change.id].rect } }] : [])
      document.propose({ kind: 'batch', changes })
      return () => { document.propose({ kind: 'batch', changes: undo }) }
    }
    /** Where `size` goes when the person points at `point`. */
    const freeSpot = ({ subject, size }: PendingPlacement, point: Point): Point => {
      const desired = originCentredOn(point, size)
      return subject.kind !== 'panel' && isRegionKind(subject.kind) ? snapToGrid(desired) : nudgeToFree(space(), size, desired)
    }
    const planFor = (target: PlacementTarget, size: Size, pick?: boolean): PlacementPlan => {
      const { subject } = target
      const s = get()
      // Where the person will be looking: a move under way counts as done.
      const camera = cameraOf(heading(), s.containerSize)
      const viewport = { offset: camera.offset, zoom: camera.zoom, containerSize: s.containerSize }
      const { space, hints } = contextOf(target)
      return planPlacement(space, size, viewport, { focusedNodeId: focusedNodeId(s), anchor: pointer, pick, fixedSize: subject.kind !== 'panel', ...hints })
    }
    const existingRects = (pending: PendingPlacement): Rect[] => {
      const { nodes } = get()
      return [...new Set(pending.existing.map((c) => c.nodeId))].flatMap((id) => (nodes[id] ? [nodes[id].rect] : []))
    }
    /** The shot that shows every choice of a target request, with the room an
     *  area would make for it and what it goes beside (never zooming in). */
    const fitShot = (target: PlacementTarget, candidates: PlacementCandidate[], existing: Rect[]): Shot => {
      const s = get()
      const rects: Rect[] = [...candidates.map((c) => (c.grows ? grownRegions(c.grows).at(-1)!.to : null) ?? { origin: c.point, size: c.size }), ...existing]
      if (candidates.length > 0) {
        const { from } = contextOf(target).hints
        if (from) rects.push(from.rect)
        const focused = focusedNodeId(s)
        if (focused && s.nodes[focused]) rects.push(s.nodes[focused].rect)
      }
      const from = heading()
      const fit = fitRects(rects, s.containerSize, 80, ZOOM_MAX, from.zoom)
      return fit ? shotOf(fit, s.containerSize) : from
    }
    /** Ends a target request: the camera goes back to where it was heading,
     *  or, at that zoom, centres `spot` (where a new node goes). */
    const endTarget = (pending: PendingPlacement, spot?: Rect) => {
      set({ pendingPlacement: null })
      if (spot) moveCamera({ center: centerOf(spot), zoom: zoomOfPlace(pending.prev) })
      else goBack(pending.prev)
    }
    // A new spot ends centred on it, whoever creates the panel: the camera
    // heads straight to where the creator (or the caller's reveal) centres it.
    const finishNewTarget = (pending: PendingPlacement, { point, size, grows }: PlacementCandidate): string | null => {
      endTarget(pending, { origin: point, size })
      const shrink = growArea(grows)
      if (pending.place) {
        const id = pending.place(point, size)
        if (id === null) shrink()
        else takeSuggestions(pending, id)
        return id
      }
      pending.onSelected?.({ kind: 'new', point, size })
      return null
    }
    /** Finishes at a spot, with what is suggested there. */
    const finishAt = (pending: PendingPlacement, spot: PlacementCandidate) => finishNewTarget({ ...pending, suggested: suggestAt(pending, spot) }, spot)
    const beginTarget = (request: PlacementRequest & { size: Size }, candidates: PlacementCandidate[]): boolean => {
      const nodes = liveNodes()
      const existing = request.availability !== 'new'
        ? request.existing.flatMap((c) => {
          const node = nodes.find((n) => dockPanels(n.dock).includes(c.panelId))
          return node ? [{ ...c, nodeId: node.id }] : []
        })
        : []
      if (candidates.length === 0 && existing.length === 0) return false
      const pending: PendingPlacement = {
        panelId: request.panelId,
        place: request.place,
        subject: request.subject,
        from: request.from,
        availability: request.availability,
        candidates,
        suggested: suggestAt(request, candidates[0]),
        accepted: { links: false, area: false },
        existing,
        hoveredIndex: null,
        freeArmed: false,
        freeGhost: null,
        size: request.size,
        // Back to where a move under way was heading, not where it was.
        prev: here(),
        onSelected: request.onSelected,
        onCancelled: request.onCancelled,
      }
      const shot = fitShot(request, candidates, existingRects(pending))
      // The request owns the camera until it ends: a peek in progress does
      // not glide back over it.
      peekOrigin = null
      set({ pendingPlacement: pending })
      moveCamera(shot)
      return true
    }

    const findRef = (preferSelection: boolean): { ref: ViewNode | null; point: Point } => {
      const s = get()
      let ref: ViewNode | null = null
      if (preferSelection && s.selection.length === 1) ref = s.nodes[s.selection[0]] ?? null
      const focused = focusedNodeId(s)
      if (!ref && focused) ref = s.nodes[focused] ?? null
      if (ref) return { ref, point: { x: ref.origin.x + ref.size.width / 2, y: ref.origin.y + ref.size.height / 2 } }
      const cs = s.containerSize
      return { ref: null, point: get().viewToCanvas({ x: cs.width / 2, y: cs.height / 2 }) }
    }

    return {
      workspaceId,
      canvasId,
      nodes: {},
      viewportOffset: initialViewport ? { x: initialViewport.x, y: initialViewport.y } : { x: 0, y: 0 },
      zoomLevel: initialViewport ? clampZoom(initialViewport.zoom) : ZOOM_DEFAULT,
      containerSize: { width: 0, height: 0 },
      ...selectionFields(readSelection()),
      focusEpoch: 0,
      nodeActiveWorktreeId: {},
      snapGuides: { lines: [] },
      suppressAutoFocus: false,
      pendingPlacement: null,
      gliding: false,
      marquee: null,
      preview: {},
      emphasis: {},

      // --- Viewport ---
      moveCamera(to, moveOptions) {
        // A move from outside (zoom, the minimap) ends keyboard-navigation
        // mode, as a pan does; keyboard navigation moves the camera itself.
        if (get().suppressAutoFocus) set({ suppressAutoFocus: false })
        moveCamera(to, moveOptions)
      },
      cameraHeading: heading,
      stopCamera,

      setZoom(level) {
        jumpCamera({ zoomLevel: clampZoom(level) })
      },

      setViewportOffset(offset) {
        // A manual pan interrupts a keyboard glide and resumes auto-focus.
        jumpCamera(get().suppressAutoFocus ? { viewportOffset: offset, suppressAutoFocus: false } : { viewportOffset: offset })
      },

      setZoomAndOffset(zoom, offset) {
        jumpCamera({ zoomLevel: clampZoom(zoom), viewportOffset: offset, suppressAutoFocus: false })
      },

      setContainerSize(size) {
        const previous = get().containerSize
        if (previous.width === size.width && previous.height === size.height) return
        const shown = size.width > 0 && size.height > 0
        if (!shown && cameraTarget) {
          const target = cameraTarget
          stopCamera()
          parkedShot = target
        }
        if (shown) lastSize = size
        // A move asked for while hidden lands as the view shows: there is
        // nothing on screen to move from.
        const parked = shown ? parkedShot : null
        if (parked) {
          parkedShot = null
          set({ containerSize: size, ...cameraFields(cameraOf(parked, size)) })
        } else {
          set({ containerSize: size })
        }
        // A canvas revealed after a target request refits once it has a size.
        if (shown) get().refreshPlacement()
      },

      canvasToView(point) {
        const { zoomLevel, viewportOffset } = get()
        return canvasToViewPoint(point, zoomLevel, viewportOffset)
      },

      viewToCanvas(point) {
        const { zoomLevel, viewportOffset } = get()
        return viewToCanvasPoint(point, zoomLevel, viewportOffset)
      },

      viewFrame(nodeId) {
        const { nodes, zoomLevel } = get()
        const node = nodes[nodeId]
        if (!node) return null
        return {
          origin: get().canvasToView(node.origin),
          size: { width: node.size.width * zoomLevel, height: node.size.height * zoomLevel },
        }
      },

      zoomToFit() {
        // Canvas items count too: a canvas of notes alone still fits.
        const canvas = document.getSnapshot().canvases[canvasId]
        const items = canvas ? canvasItems(canvas).map(({ item }) => item.rect) : []
        frame([...liveNodes().map((n) => n.rect), ...items], 60, ZOOM_MAX)
      },

      zoomToSelection() {
        const target = selectedRects()
        if (target.length === 0) {
          get().zoomToFit()
          return
        }
        // Cap a single one so a small panel or note is not blown up.
        const maxZoom = target.length === 1 ? Math.min(ZOOM_MAX, 1.5) : ZOOM_MAX
        frame(target, 60, maxZoom)
      },

      // --- Geometry ---
      moveNode(nodeId, origin) {
        const node = get().nodes[nodeId]
        if (!node) return
        setPreview({ ...get().preview, [nodeId]: { origin, size: node.size } })
      },

      resizeNode(nodeId, size, origin) {
        const node = get().nodes[nodeId]
        if (!node) return
        setPreview({ ...get().preview, [nodeId]: { origin: origin ?? node.origin, size } })
      },

      previewRects(rects) {
        const preview = { ...get().preview }
        for (const { nodeId, rect } of rects) if (get().nodes[nodeId]) preview[nodeId] = rect
        setPreview(preview)
      },

      clearPreview() {
        if (Object.keys(get().preview).length > 0) setPreview({})
      },

      commitPreview() {
        const doc = document.getSnapshot().canvases[canvasId]
        const rects = Object.entries(get().preview).flatMap(([nodeId, rect]) => {
          const current = doc?.nodes[nodeId]?.rect
          return current && !sameRect(current, rect) ? [{ nodeId, rect }] : []
        })
        if (rects.length > 0) document.propose({ kind: 'setNodeRects', canvasId, rects })
        setPreview({})
      },

      setNodeRects(rects) {
        if (rects.length === 0) return true
        return propose({ kind: 'setNodeRects', canvasId, rects: rects.map((r) => ({ nodeId: r.nodeId, rect: r.rect })) })
      },

      // --- Focus, stacking, pins ---
      focusNode(nodeId) {
        const raised = raise(nodeId)
        if (!raised) return
        set({
          ...raised,
          ...writeSelection([nodeId], true),
          focusEpoch: get().focusEpoch + 1,
          // An explicit focus ends keyboard-navigation mode.
          suppressAutoFocus: false,
        })
        clientState?.focus(activePanelOf(nodeId))
      },

      unfocus() {
        // Deactivate the lead but keep the rings.
        set(writeSelection(get().selection, false, get().selectedItems))
      },

      focusAndCenter(nodeId) {
        const raised = raise(nodeId)
        if (!raised) return
        set({
          ...raised,
          ...writeSelection([nodeId], true),
          focusEpoch: get().focusEpoch + 1,
        })
        clientState?.focus(activePanelOf(nodeId))
        // An open target request frames the canvas itself; a reveal (the
        // source panel the request came from) must not glide away from it.
        if (get().pendingPlacement) return
        peekOrigin = null
        moveCamera({ center: centerOf(get().nodes[nodeId].rect) })
      },

      peek(nodeId, options) {
        const node = nodeId ? get().nodes[nodeId] : undefined
        if (node) {
          // Moving from one peeked node to the next keeps the first origin.
          peekOrigin ??= here()
          get().setEmphasis('peek', 'peek', [node.id])
          moveCamera({ center: centerOf(node.rect) })
          return
        }
        get().setEmphasis('peek', 'peek', [])
        const origin = peekOrigin
        peekOrigin = null
        if (origin) goBack(origin, options)
      },

      moveToFront(nodeId) {
        const raised = raise(nodeId)
        if (raised) set(raised)
      },

      moveToBack(nodeId) {
        const node = get().nodes[nodeId]
        if (!node) return
        const min = Math.min(...Object.values(get().nodes).map((n) => n.zOrder))
        zOrders.set(nodeId, min - 1)
        set({ nodes: { ...get().nodes, [nodeId]: { ...node, zOrder: min - 1 } } })
      },

      toggleLock(nodeId) {
        const node = get().nodes[nodeId]
        if (!node) return
        if (locked.has(nodeId)) locked.delete(nodeId)
        else locked.add(nodeId)
        set({ nodes: { ...get().nodes, [nodeId]: { ...node, isLocked: locked.has(nodeId) } } })
      },

      setEmphasis(source, kind, ids) {
        const current = get().emphasis[source]
        if (ids.length === 0) {
          if (!current) return
          const { [source]: _cleared, ...rest } = get().emphasis
          set({ emphasis: rest })
          return
        }
        if (current && current.kind === kind && sameNodes(current.ids, ids)) return
        set({ emphasis: { ...get().emphasis, [source]: { kind, ids: [...ids] } } })
      },

      setNodeAnimationState(nodeId, animationState) {
        const node = get().nodes[nodeId]
        if (!node || node.animationState === animationState) return
        set({ nodes: { ...get().nodes, [nodeId]: { ...node, animationState } } })
      },

      finalizeRemoveNode(nodeId) {
        const node = get().nodes[nodeId]
        if (!node || node.animationState !== 'exiting') return
        const { [nodeId]: _gone, ...nodes } = get().nodes
        zOrders.delete(nodeId)
        locked.delete(nodeId)
        set({ nodes })
      },

      setNodeActiveWorktree(nodeId, worktreeId) {
        const current = get().nodeActiveWorktreeId
        if (current[nodeId] === worktreeId) return
        if (worktreeId === null && !(nodeId in current)) return
        const next = { ...current }
        if (worktreeId === null) delete next[nodeId]
        else next[nodeId] = worktreeId
        set({ nodeActiveWorktreeId: next })
      },

      nodeForPanel(panelId) {
        return liveNodes().find((n) => dockPanels(n.dock).includes(panelId))?.id ?? null
      },

      sortedNodesByCreationOrder() {
        return liveNodes().sort((a, b) => a.creationIndex - b.creationIndex)
      },

      nextNode() {
        const sorted = get().sortedNodesByCreationOrder()
        if (sorted.length === 0) return null
        const index = sorted.findIndex((n) => n.id === focusedNodeId(get()))
        return index === -1 ? sorted[0].id : sorted[(index + 1) % sorted.length].id
      },

      previousNode() {
        const sorted = get().sortedNodesByCreationOrder()
        if (sorted.length === 0) return null
        const index = sorted.findIndex((n) => n.id === focusedNodeId(get()))
        return index === -1 ? sorted[sorted.length - 1].id : sorted[(index - 1 + sorted.length) % sorted.length].id
      },

      // --- Selection and overlays ---
      // Pure selection never activates, so a marquee cannot leave a node
      // looking active while outside the moved set.
      select({ nodes, items }, additive) {
        let selected = additive ? get().selection : []
        for (const id of nodes) selected = withLead(selected, id)
        const already = additive ? get().selectedItems : []
        selectOnly(selected, [...already, ...items.filter((item) => !already.some((other) => sameItem(other, item)))])
      },

      selectNodes(ids, additive) {
        get().select({ nodes: ids, items: [] }, additive)
      },

      selectItem(item) {
        get().select({ nodes: [], items: [item] })
      },

      clearSelection() {
        set(writeSelection([], false))
      },

      selectAll() {
        const canvas = document.getSnapshot().canvases[canvasId]
        get().select({
          nodes: liveNodes().map((n) => n.id),
          items: canvas ? canvasItems(canvas).map(({ kind, item }) => ({ kind, id: item.id })) : [],
        })
      },

      toggleNodeSelection(nodeId) {
        const s = get().selection
        selectOnly(s.includes(nodeId) ? s.filter((x) => x !== nodeId) : [...s, nodeId], get().selectedItems)
      },

      toggleItemSelection(item) {
        const { selection, selectedItems } = get()
        selectOnly(selection, isSelected(get(), item) ? selectedItems.filter((other) => !sameItem(other, item)) : [...selectedItems, item])
      },

      selectedRects,

      async deleteSelection() {
        const things: CanvasThings = { nodes: selectedNodes().map((node) => node.id), items: get().selectedItems }
        const removed = await removeFromCanvas(workspaceId, canvasId, things).catch(() => false)
        if (removed) get().unfocus()
      },

      setSnapGuides(guides) {
        set({ snapGuides: guides })
      },

      clearSnapGuides() {
        if (get().snapGuides.lines.length > 0) set({ snapGuides: { lines: [] } })
      },

      setMarquee(marquee) {
        set({ marquee })
      },

      // --- Keyboard navigation ---
      navigateDirection(dir) {
        const { ref, point } = findRef(false)
        const best = findNodeInDirection(liveNodes(), point, dir, ref?.id)
        if (best) get().focusAndCenter(best.id)
      },

      navigateSelect(dir) {
        const { ref, point } = findRef(true)
        const best = findNodeInDirection(liveNodes(), point, dir, ref?.id)
        if (!best) return
        // Select without activating so no panel grabs the keyboard and the next
        // arrow keeps navigating; the viewport glides to centre it.
        const raised = raise(best.id)
        set({ ...(raised ?? {}), ...writeSelection([best.id], false), suppressAutoFocus: true })
        moveCamera({ center: centerOf(get().nodes[best.id].rect) })
      },

      panViewport(dir) {
        if (!get().suppressAutoFocus) set({ suppressAutoFocus: true })
        // Stack from the heading so repeated presses do not chase it.
        const { center: c, zoom } = heading()
        const step = PAN_STEP / zoom
        const center =
          dir === 'up' ? { x: c.x, y: c.y - step }
          : dir === 'down' ? { x: c.x, y: c.y + step }
          : dir === 'left' ? { x: c.x - step, y: c.y }
          : { x: c.x + step, y: c.y }
        moveCamera({ center })
      },

      // --- Arrangement ---
      autoLayout() {
        const s = get()
        const area = {
          width: s.containerSize.width > 0 ? s.containerSize.width / s.zoomLevel : 0,
          height: s.containerSize.height > 0 ? s.containerSize.height / s.zoomLevel : 0,
        }
        // Panels of an area stay in it, and the rest go nowhere near what stays.
        const doc = document.getSnapshot()
        const canvas = doc.canvases[canvasId]
        const items = canvas ? canvasItems(canvas) : []
        const sorted = get().sortedNodesByCreationOrder()
        const { nodes: free } = withoutHoldings(doc, canvasId, { nodes: sorted.map((node) => node.id), items: items.map(({ kind, item }) => ({ kind, id: item.id })) })
        const moves = (node: ViewNode) => canMoveNode(node) && free.includes(node.id)
        const stays = [...sorted.filter((node) => !moves(node)).map((node) => node.rect), ...items.map(({ item }) => item.rect)]
        const rects = autoLayoutRects(sorted.filter(moves), area, stays)
        if (rects.length === 0) return
        get().setNodeRects(rects)
        get().zoomToFit()
      },

      stackSelected(axis, gap = 16) {
        arrangeSelected((boxes) => stackRects(boxes, axis, gap))
      },

      tidyGridSelected(gap = 16) {
        arrangeSelected((boxes) => tidyGridRects(boxes, gap))
      },

      // --- Placement ---
      placeTarget(size, placeOptions = {}) {
        const { position, exact } = placeOptions
        const { space: all, hints } = contextOf({ subject: { kind: 'panel', type: '' } })
        const spot = position || !hints.from ? null : bestSpot(all, size, { ...hints, grow: false })
        const rect = spot ? { origin: spot.point, size: spot.size } : newNodeRect(space(), size, { besideId: focusedNodeId(get()), position, exact })
        return { to: 'canvas', canvasId, nodeId: newId(), stackId: newId(), rect }
      },

      placePanel(panelId, placeOptions = {}) {
        const type = document.getSnapshot().panels[panelId]?.type
        const size = placeOptions.size ?? panelDefaultSize(type)
        const at = get().placeTarget(size, placeOptions)
        if (!propose({ kind: 'placePanel', id: panelId, at })) return null
        if (placeOptions.focus !== false) get().focusNode(at.nodeId)
        return at.nodeId
      },

      // --- Interactive placement ---
      setPlacementPointer(point) {
        pointer = point
      },

      refreshPlacement({ retarget = false } = {}) {
        const open = get().pendingPlacement
        if (!open || open.freeArmed) return
        const pending = retarget ? { ...open, from: undefined } : open
        const plan = pending.availability === 'existing' ? null : planFor(pending, pending.size)
        const candidates = plan?.kind === 'pick' ? plan.candidates : []
        if (candidates.length === 0 && pending.existing.length === 0) return
        set({ pendingPlacement: { ...pending, candidates, suggested: suggestAt(pending, candidates[0]), hoveredIndex: null } })
        moveCamera(fitShot(pending, candidates, existingRects(pending)))
      },

      setFreeArmed(armed) {
        const pending = get().pendingPlacement
        if (!pending || pending.availability === 'existing' || pending.freeArmed === armed) return
        set({ pendingPlacement: { ...pending, freeArmed: armed, hoveredIndex: null, freeGhost: armed ? pending.freeGhost : null } })
      },

      updatePlacementCursor(point) {
        const pending = get().pendingPlacement
        if (!pending || pending.availability === 'existing') return
        const placed = freeSpot(pending, point)
        const current = pending.freeGhost
        if (current && current.point.x === placed.x && current.point.y === placed.y) return
        const freeGhost = { point: placed, size: pending.size }
        set({ pendingPlacement: { ...pending, freeGhost, suggested: suggestAt(pending, freeGhost) } })
      },

      commitFreePlacement(point) {
        const pending = get().pendingPlacement
        if (!pending || pending.availability === 'existing') return null
        return finishAt(pending, { point: freeSpot(pending, point), size: pending.size })
      },

      setPlacementHover(index) {
        const pending = get().pendingPlacement
        if (!pending || pending.hoveredIndex === index) return
        set({ pendingPlacement: { ...pending, hoveredIndex: index, suggested: suggestAt(pending, pending.candidates[index ?? 0]) } })
      },

      toggleSuggestion(what) {
        const pending = get().pendingPlacement
        if (pending) set({ pendingPlacement: { ...pending, accepted: { ...pending.accepted, [what]: !pending.accepted[what] } } })
      },

      beginPlacement(request) {
        const previous = get().pendingPlacement
        if (previous) {
          endTarget(previous)
          if (!request.panelId || previous.panelId !== request.panelId) previous.onCancelled()
        }
        const { subject } = request
        const size = request.size ?? (subject.kind === 'panel' ? panelDefaultSize(subject.type) : ITEM_SIZE[subject.kind])
        const plan = request.availability === 'existing' ? null : planFor(request, size, request.pick)
        // Nothing to choose between (an empty canvas, or picking off).
        if (plan?.kind === 'place') {
          const shrink = growArea(plan.grows)
          if (request.place) {
            const placed = request.place(plan.point, size) !== null
            if (!placed) shrink()
            return placed
          }
          request.onSelected?.({ kind: 'new', point: plan.point, size })
          return true
        }
        return beginTarget({ ...request, size }, plan?.candidates ?? [])
      },

      pickPlacementSpot(index) {
        const pending = get().pendingPlacement
        const candidate = pending?.candidates[index]
        if (!pending || !candidate) return null
        return finishAt(pending, candidate)
      },

      pickExistingPanel(panelId) {
        const pending = get().pendingPlacement
        if (!pending?.existing.some((c) => c.panelId === panelId)) return
        endTarget(pending)
        pending.onSelected?.({ kind: 'existing', panelId })
      },

      cancelPlacement() {
        const pending = get().pendingPlacement
        if (!pending) return
        endTarget(pending)
        pending.onCancelled()
      },

      dispose() {
        stopCamera()
        stopDocument()
        flushViewport()
        if (typeof window !== 'undefined') window.removeEventListener('pagehide', flushViewport)
        stopMirror()
        stopSelection()
      },
    }
  })

  // --- Wiring ---
  syncDocument()
  const stopDocument = document.subscribe(syncDocument)

  // Mirror the viewport (once it settles) into the client state. Disposing or
  // unloading flushes a pending viewport, so the last pan is kept. A
  // selection that loses its active node releases panel focus (focus.ts).
  let viewportTimer: ReturnType<typeof setTimeout> | undefined
  const copyViewport = () => {
    viewportTimer = undefined
    const s = store.getState()
    clientState?.setViewport(canvasId, { x: s.viewportOffset.x, y: s.viewportOffset.y, zoom: s.zoomLevel })
  }
  const flushViewport = () => {
    if (!viewportTimer) return
    clearTimeout(viewportTimer)
    copyViewport()
  }
  // A renderer reload does not dispose the store.
  if (typeof window !== 'undefined') window.addEventListener('pagehide', flushViewport)
  const stopMirror = clientState
    ? store.subscribe((state, prev) => {
      if (focusedNodeId(prev) && !focusedNodeId(state)) releaseCanvasFocus(document.getSnapshot(), canvasId, clientState)
      if (state.zoomLevel !== prev.zoomLevel || state.viewportOffset !== prev.viewportOffset) {
        if (viewportTimer) clearTimeout(viewportTimer)
        viewportTimer = setTimeout(copyViewport, VIEWPORT_MIRROR_MS)
      }
    })
    : () => {}

  // A selection written elsewhere (a reveal) shows here at once.
  let seenSelection = readSelection()
  const stopSelection = clientState
    ? clientState.subscribe(() => {
      const current = readSelection()
      if (current === seenSelection) return
      seenSelection = current
      if (writing) return
      const fields = selectionFields(current)
      const s = store.getState()
      if (sameNodes(s.selection, fields.selection) && sameItems(s.selectedItems, fields.selectedItems) && s.selectionActive === fields.selectionActive) return
      store.setState(fields)
    })
    : () => {}

  return store
}
