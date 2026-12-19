// The client view of one canvas (architecture 5, 13.5): the document's nodes
// with this client's z-order, pins, animation state and gesture previews laid
// over them, plus viewport, zoom, selection, snap guides, the marquee and the
// pending panel target. The selection is client state's (one per canvas):
// `selection` and `selectionActive` are its copy here, for selectors, and
// every change writes it there first. Only moves, resizes and arrangement reach the
// document, each as one `setNodeRects` op when the gesture ends; everything
// else here is client state and never leaves this client.
//
// `nodes` keeps its identity across pan and zoom frames and every node object
// keeps its identity until that node changes, so selectors and memoised node
// views skip work.

import { createStore, type StoreApi } from 'zustand/vanilla'
import {
  autoLayout as autoLayoutRects,
  boundingRect,
  canvasToView as canvasToViewPoint,
  newNodeRect,
  findNodeInDirection,
  nudgeToFree,
  planPlacement,
  sameRect,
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
  type Size,
} from '@workspace/canvas/contract'
import type { CanvasModel } from '@workspace/document/contract'
import {
  canvasItems,
  canvasSpace,
  dockPanels,
  type DocBatch,
  type DocChange,
  type DockNode,
  type NodeId,
  type PanelId,
  type PlaceTarget,
  type WorkspaceDocument,
} from '@workspace/document/contract'
import type { CanvasSelection, ClientState, Viewport } from '@client/document'
import { clampZoom, PAN_STEP, ZOOM_DEFAULT, ZOOM_MAX, ZOOM_MIN } from './constants'
import { canvasHost, panelDefaultSize } from './ports'
import { focusedNodeId, withLead } from './selection'
import { canMoveNode } from './rules'
import { releaseCanvasFocus } from './focus'
import type { LayeredEmphasis, NodeEmphasis } from './emphasis'
import { cameraOf, cameraSettled, shotOf, stepCamera, STILL, type Camera, type CameraMotion, type Shot } from './parts/camera'
import { dockLeaf } from '@client/host'

// --- State ---------------------------------------------------------------------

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

export type PanelTargetAvailability = 'new' | 'existing' | 'both'

export type CanvasPanelTargetChoice =
  | { kind: 'new'; point: Point; size: Size }
  | { kind: 'existing'; panelId: PanelId }

export interface PanelTargetRequest {
  /** A record the caller already created; a new spot is handed to `place`. */
  panelId?: PanelId
  place?: (point: Point | undefined, size: Size) => NodeId | null
  panelType: string
  availability: PanelTargetAvailability
  existing: { panelId: PanelId; title: string }[]
  onSelected?: (choice: CanvasPanelTargetChoice) => void
  onCancelled: () => void
  size?: Size
  /** The person picks among spots when there is a choice (default true);
   *  off, a new panel goes to the next free spot. */
  pick?: boolean
}

/** A camera position to come back to: the target of a move under way, or,
 *  with none, the camera exactly as it is (which needs no view size). */
export type CameraPlace = { shot: Shot } | { camera: Camera }

export interface PendingPanelTarget {
  panelId?: PanelId
  place?: PanelTargetRequest['place']
  panelType: string
  availability: PanelTargetAvailability
  candidates: PlacementCandidate[]
  existing: { panelId: PanelId; nodeId: NodeId; title: string }[]
  hoveredIndex: number | null
  freeArmed: boolean
  freeGhost: { point: Point; size: Size } | null
  size: Size
  /** Where the camera was heading when the request began. */
  prev: CameraPlace
  onSelected?: (choice: CanvasPanelTargetChoice) => void
  onCancelled: () => void
}

export interface CanvasViewState {
  readonly workspaceId: string
  readonly canvasId: string
  nodes: Record<NodeId, ViewNode>
  viewportOffset: Point
  zoomLevel: number
  containerSize: Size
  /** Ordered selection, lead last (selection.ts): the client state's
   *  selection of this canvas, read here. */
  selection: NodeId[]
  selectionActive: boolean
  /** Increases on every activation, so re-focusing the same node is visible. */
  focusEpoch: number
  /** Each node's active-tab worktree, published by the node view. */
  nodeActiveWorktreeId: Record<NodeId, string | null>
  snapGuides: { lines: SnapGuideLine[] }
  /** Keyboard movement (Cmd+Arrow, Shift+Arrow) holds off auto-focus. */
  suppressAutoFocus: boolean
  pendingPanelTarget: PendingPanelTarget | null
  marquee: Marquee | null
  /** Rects of a gesture in progress, sent as one op when it ends. */
  preview: Record<NodeId, Rect>
  /** Nodes other layers emphasise, by layer (emphasis.ts). */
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
  /** Marks `nodeIds` with `kind` for the layer `source`; none clears it. */
  setNodeEmphasis(source: string, kind: NodeEmphasis, nodeIds: readonly NodeId[]): void
  setNodeAnimationState(nodeId: NodeId, state: NodeAnimation): void
  /** Drops a node whose exit animation finished. */
  finalizeRemoveNode(nodeId: NodeId): void
  setNodeActiveWorktree(nodeId: NodeId, worktreeId: string | null): void
  nodeForPanel(panelId: PanelId): NodeId | null
  sortedNodesByCreationOrder(): ViewNode[]
  nextNode(): NodeId | null
  previousNode(): NodeId | null

  // Selection and overlays
  selectNodes(ids: readonly NodeId[], additive?: boolean): void
  clearSelection(): void
  selectAll(): void
  toggleNodeSelection(nodeId: NodeId): void
  /** Closes every panel of the selected nodes, through the host's confirms. */
  deleteSelection(): Promise<void>
  setSnapGuides(guides: { lines: SnapGuideLine[] }): void
  clearSnapGuides(): void
  setMarquee(marquee: Marquee | null): void

  // Keyboard navigation
  navigateDirection(dir: Direction): void
  navigateSelect(dir: Direction): void
  panViewport(dir: Direction): void

  // Arrangement: one op each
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
  refreshPlacement(): void
  setFreeArmed(armed: boolean): void
  updatePlacementCursor(point: Point): void
  commitFreePlacement(point: Point): NodeId | null
  setPlacementHover(index: number | null): void
  beginPanelTarget(request: PanelTargetRequest): boolean
  selectNewPanelTarget(index: number): NodeId | null
  selectExistingPanelTarget(panelId: PanelId): void
  cancelPanelTarget(): void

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

/** The view's selection fields for a client state selection: `active` is
 *  the lead while the selection is active. */
function selectionFields(selection: CanvasSelection | undefined): Pick<CanvasViewState, 'selection' | 'selectionActive'> {
  if (!selection || selection.nodes.length === 0) return { selection: NO_NODES, selectionActive: false }
  const nodes = selection.active ? withLead(selection.nodes, selection.active) : [...selection.nodes]
  return { selection: nodes, selectionActive: !!selection.active }
}

const sameNodes = (a: readonly NodeId[], b: readonly NodeId[]) => a.length === b.length && a.every((id, i) => id === b[i])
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
  const writeSelection = (nodes: readonly NodeId[], active: boolean): Pick<CanvasViewState, 'selection' | 'selectionActive'> => {
    const next: CanvasSelection = { nodes: [...nodes], active: active && nodes.length > 0 ? nodes[nodes.length - 1] : null }
    if (clientState) {
      writing = true
      try { clientState.setSelection(canvasId, next) } finally { writing = false }
    } else {
      ownSelection = next
    }
    return selectionFields(readSelection())
  }

  const stopCamera = () => {
    if (cameraRaf) cancelAnimationFrame(cameraRaf)
    cameraRaf = 0
    cameraTarget = null
    cameraVelocity = { ...STILL }
    parkedShot = null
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
      if (!changed) return null
      const patch: Partial<CanvasViewState> = { nodes: next }
      const live = (id: NodeId) => !!next[id] && next[id].animationState !== 'exiting'
      if (state.selection.some((id) => !live(id))) {
        const wasActive = focusedNodeId(state)
        Object.assign(patch, writeSelection(state.selection.filter(live), !!wasActive && live(wasActive)))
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
      let lastFrameAt = performance.now()
      const tick = (now: number) => {
        cameraRaf = 0
        const t = cameraTarget
        if (!t) return
        const size = get().containerSize
        const next = stepCamera({ shot: shotNow(), velocity: cameraVelocity }, t, now - lastFrameAt)
        lastFrameAt = now
        if (cameraSettled(next, t, size)) {
          stopCamera()
          set(cameraFields(cameraOf(t, size)))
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
    /** What is on the canvas now, for placing something new. */
    const space = (): CanvasSpace => {
      const canvas = document.getSnapshot().canvases[canvasId]
      return canvas ? canvasSpace(canvas, liveBoxes()) : { nodes: liveBoxes(), solids: [], regions: [] }
    }
    const selectedNodes = (): ViewNode[] => {
      const { nodes, selection } = get()
      return selection.flatMap((id) => (nodes[id] && nodes[id].animationState !== 'exiting' ? [nodes[id]] : []))
    }

    // --- Panel target helpers ---
    const planFor = (size: Size, pick?: boolean): PlacementPlan => {
      const s = get()
      // Where the person will be looking: a move under way counts as done.
      const camera = cameraOf(heading(), s.containerSize)
      const viewport = { offset: camera.offset, zoom: camera.zoom, containerSize: s.containerSize }
      return planPlacement(space(), size, viewport, { focusedNodeId: focusedNodeId(s), anchor: pointer, pick })
    }
    const existingRects = (pending: PendingPanelTarget): Rect[] => {
      const { nodes } = get()
      return [...new Set(pending.existing.map((c) => c.nodeId))].flatMap((id) => (nodes[id] ? [nodes[id].rect] : []))
    }
    /** The shot that shows every choice of a target request (never zooming in). */
    const fitShot = (candidates: PlacementCandidate[], existing: Rect[]): Shot => {
      const s = get()
      const rects: Rect[] = [...candidates.map((c) => ({ origin: c.point, size: c.size })), ...existing]
      if (candidates.length > 0) {
        const focused = focusedNodeId(s)
        if (focused && s.nodes[focused]) rects.push(s.nodes[focused].rect)
      }
      const from = heading()
      const fit = fitRects(rects, s.containerSize, 80, ZOOM_MAX, from.zoom)
      return fit ? shotOf(fit, s.containerSize) : from
    }
    /** Ends a target request: the camera goes back to where it was heading,
     *  or, at that zoom, centres `spot` (where a new node goes). */
    const endTarget = (pending: PendingPanelTarget, spot?: Rect) => {
      set({ pendingPanelTarget: null })
      if (spot) moveCamera({ center: centerOf(spot), zoom: zoomOfPlace(pending.prev) })
      else goBack(pending.prev)
    }
    // A new spot ends centred on it, whoever creates the panel: the camera
    // heads straight to where the creator (or the caller's reveal) centres it.
    const finishNewTarget = (pending: PendingPanelTarget, point: Point, size: Size): NodeId | null => {
      endTarget(pending, { origin: point, size })
      if (pending.place) return pending.place(point, size)
      pending.onSelected?.({ kind: 'new', point, size })
      return null
    }
    const beginTarget = (request: PanelTargetRequest & { size: Size }, candidates: PlacementCandidate[]): boolean => {
      const nodes = liveNodes()
      const existing = request.availability !== 'new'
        ? request.existing.flatMap((c) => {
          const node = nodes.find((n) => dockPanels(n.dock).includes(c.panelId))
          return node ? [{ ...c, nodeId: node.id }] : []
        })
        : []
      if (candidates.length === 0 && existing.length === 0) return false
      const pending: PendingPanelTarget = {
        panelId: request.panelId,
        place: request.place,
        panelType: request.panelType,
        availability: request.availability,
        candidates,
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
      const shot = fitShot(candidates, existingRects(pending))
      // The request owns the camera until it ends: a peek in progress does
      // not glide back over it.
      peekOrigin = null
      set({ pendingPanelTarget: pending })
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
      pendingPanelTarget: null,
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
        const s = get()
        let target = selectedNodes()
        if (target.length === 0) {
          const focused = focusedNodeId(s)
          if (focused && s.nodes[focused]) target = [s.nodes[focused]]
        }
        if (target.length === 0) {
          get().zoomToFit()
          return
        }
        // Cap a single node so a small panel is not blown up.
        const maxZoom = target.length === 1 ? Math.min(ZOOM_MAX, 1.5) : ZOOM_MAX
        frame(target.map((n) => n.rect), 60, maxZoom)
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
        set(writeSelection(get().selection, false))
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
        if (get().pendingPanelTarget) return
        peekOrigin = null
        moveCamera({ center: centerOf(get().nodes[nodeId].rect) })
      },

      peek(nodeId, options) {
        const node = nodeId ? get().nodes[nodeId] : undefined
        if (node) {
          // Moving from one peeked node to the next keeps the first origin.
          peekOrigin ??= here()
          get().setNodeEmphasis('peek', 'peek', [node.id])
          moveCamera({ center: centerOf(node.rect) })
          return
        }
        get().setNodeEmphasis('peek', 'peek', [])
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

      setNodeEmphasis(source, kind, nodeIds) {
        const current = get().emphasis[source]
        if (nodeIds.length === 0) {
          if (!current) return
          const { [source]: _cleared, ...rest } = get().emphasis
          set({ emphasis: rest })
          return
        }
        if (current && current.kind === kind && current.nodeIds.length === nodeIds.length && current.nodeIds.every((id, i) => id === nodeIds[i])) return
        set({ emphasis: { ...get().emphasis, [source]: { kind, nodeIds: [...nodeIds] } } })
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
      selectNodes(ids, additive) {
        if (additive) {
          let next = get().selection
          for (const id of ids) next = withLead(next, id)
          set(writeSelection(next, false))
          return
        }
        set(writeSelection([...new Set(ids)], false))
      },

      clearSelection() {
        set(writeSelection([], false))
      },

      selectAll() {
        set(writeSelection(liveNodes().map((n) => n.id), false))
      },

      toggleNodeSelection(nodeId) {
        const s = get().selection
        set(writeSelection(s.includes(nodeId) ? s.filter((x) => x !== nodeId) : [...s, nodeId], false))
      },

      async deleteSelection() {
        const panelIds = new Set<PanelId>()
        for (const node of selectedNodes()) for (const id of dockPanels(node.dock)) panelIds.add(id)
        if (panelIds.size === 0) return
        const closed = await canvasHost().closePanels(workspaceId, [...panelIds]).catch(() => false)
        if (closed) set(writeSelection(get().selection, false))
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
        const rects = autoLayoutRects(get().sortedNodesByCreationOrder().filter(canMoveNode), area)
        if (rects.length === 0) return
        get().setNodeRects(rects)
        get().zoomToFit()
      },

      stackSelected(axis, gap = 16) {
        get().setNodeRects(stackRects(selectedNodes().filter(canMoveNode), axis, gap))
      },

      tidyGridSelected(gap = 16) {
        get().setNodeRects(tidyGridRects(selectedNodes().filter(canMoveNode), gap))
      },

      // --- Placement ---
      placeTarget(size, placeOptions = {}) {
        const { position, exact } = placeOptions
        const rect = newNodeRect(space(), size, { besideId: focusedNodeId(get()), position, exact })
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

      // --- Interactive panel target ---
      setPlacementPointer(point) {
        pointer = point
      },

      refreshPlacement() {
        const pending = get().pendingPanelTarget
        if (!pending || pending.freeArmed) return
        const plan = pending.availability === 'existing' ? null : planFor(pending.size)
        const candidates = plan?.kind === 'pick' ? plan.candidates : []
        if (candidates.length === 0 && pending.existing.length === 0) return
        set({ pendingPanelTarget: { ...pending, candidates, hoveredIndex: null } })
        moveCamera(fitShot(candidates, existingRects(pending)))
      },

      setFreeArmed(armed) {
        const pending = get().pendingPanelTarget
        if (!pending || pending.availability === 'existing' || pending.freeArmed === armed) return
        set({ pendingPanelTarget: { ...pending, freeArmed: armed, freeGhost: armed ? pending.freeGhost : null } })
      },

      updatePlacementCursor(point) {
        const pending = get().pendingPanelTarget
        if (!pending || pending.availability === 'existing') return
        const desired = { x: point.x - pending.size.width / 2, y: point.y - pending.size.height / 2 }
        const placed = nudgeToFree(space(), pending.size, desired)
        const current = pending.freeGhost
        if (current && current.point.x === placed.x && current.point.y === placed.y) return
        set({ pendingPanelTarget: { ...pending, freeGhost: { point: placed, size: pending.size } } })
      },

      commitFreePlacement(point) {
        const pending = get().pendingPanelTarget
        if (!pending || pending.availability === 'existing') return null
        const desired = { x: point.x - pending.size.width / 2, y: point.y - pending.size.height / 2 }
        return finishNewTarget(pending, nudgeToFree(space(), pending.size, desired), pending.size)
      },

      setPlacementHover(index) {
        const pending = get().pendingPanelTarget
        if (!pending || pending.hoveredIndex === index) return
        set({ pendingPanelTarget: { ...pending, hoveredIndex: index } })
      },

      beginPanelTarget(request) {
        const previous = get().pendingPanelTarget
        if (previous) {
          endTarget(previous)
          if (!request.panelId || previous.panelId !== request.panelId) previous.onCancelled()
        }
        const size = request.size ?? panelDefaultSize(request.panelType)
        const plan = request.availability === 'existing' ? null : planFor(size, request.pick)
        // Nothing to choose between (an empty canvas, or picking off).
        if (plan?.kind === 'place') {
          if (request.place) return request.place(plan.point, size) !== null
          request.onSelected?.({ kind: 'new', point: plan.point, size })
          return true
        }
        return beginTarget({ ...request, size }, plan?.candidates ?? [])
      },

      selectNewPanelTarget(index) {
        const pending = get().pendingPanelTarget
        const candidate = pending?.candidates[index]
        if (!pending || !candidate) return null
        return finishNewTarget(pending, candidate.point, candidate.size)
      },

      selectExistingPanelTarget(panelId) {
        const pending = get().pendingPanelTarget
        if (!pending?.existing.some((c) => c.panelId === panelId)) return
        endTarget(pending)
        pending.onSelected?.({ kind: 'existing', panelId })
      },

      cancelPanelTarget() {
        const pending = get().pendingPanelTarget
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
      if (sameNodes(s.selection, fields.selection) && s.selectionActive === fields.selectionActive) return
      store.setState(fields)
    })
    : () => {}

  return store
}
