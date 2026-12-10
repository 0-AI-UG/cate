// A floating node on the canvas: its frame (border, emphasis outline, resize
// band, lock and close) around the node's mini dock, which the dock
// layer renders. Moving the whole node or detaching a tab goes through the
// drag layer.

import React, { useCallback, useEffect, useRef, useState } from 'react'
import { createPortal } from 'react-dom'
import { Lock, LockOpen, X } from 'lucide-react'
import { Tooltip } from '../../../kernel/interaction'
import { clientStateFor, documentStoreFor } from '@client/document'
import { useClientState, useDocument } from '../../document'
import { dockPanels, stackOfPanel, type NodeId, type PanelId } from '@workspace/document/contract'
import type { ActionId } from '@kernel/interaction/contract'
import { PanelRelationHandle, useCanConnectFrom } from '../../../workspace/relations'
import { showPanelMenu } from '../../host'
import { canvasDrag, canvasHost, panelMinimumSize } from './ports'
import { activeNodePanelId, type ViewNode } from './store'
import { isGroupDragMember, isSelected as isNodeSelected } from './selection'
import { canMoveNode } from './rules'
import { useNodeFocus } from './focus'
import { layeredEmphasisOf, nodeEmphasis } from './emphasis'
import { useCanvasTopOverlayTarget, useCanvasView, useCanvasViewStore } from './context'
import { useIsDragging, useIsDragSource } from './dragState'
import { isFileDrag } from '../../../workspace/files'
import { useCanvasNodeStyle } from './useCanvasNodeStyle'
import { useNodeResize } from './useNodeResize'
import { NodeResizeOverlay } from './NodeResizeOverlay'
import { canvasSlots } from './slots'
import { useCanvasUi } from './uiState'
import { usePanelWorktrees, useWorktreeColor } from '../../../workspace/repository'
import type { ResizeEdge } from './parts/resizeEdge'

const GRAB_STRIP_HEIGHT = 22
const TAB_ICON_SIZE = 12

const NODE_STYLES_MARKER = '/* cate-canvas-node */'
const NODE_STYLES = `${NODE_STYLES_MARKER}
/* The tab bar's bottom border matches the active tab so it reads as one surface. */
[data-node-id] .dock-tab-bar { border-bottom-color: var(--surface-3) !important; }
/* Tab bar actions are noise on an unfocused node; status that reports state
   (data-tab-bar-state) stays. */
[data-node-id][data-node-active="false"] .dock-tab-bar button:not([data-tab-bar-state]),
[data-node-id][data-node-active="false"] .dock-tab-bar .group > span:last-child {
  opacity: 0 !important;
  pointer-events: none !important;
}
`

let stylesInjected = false
function ensureStyles(): void {
  if (stylesInjected || typeof document === 'undefined') return
  // Replace an earlier module's copy on hot reload instead of stacking them.
  for (const previous of document.head.querySelectorAll('style')) {
    if (previous.textContent?.includes(NODE_STYLES_MARKER)) previous.remove()
  }
  const style = document.createElement('style')
  style.textContent = NODE_STYLES
  document.head.appendChild(style)
  stylesInjected = true
}

// Under the hand tool a left press pans, so node handlers let it bubble.
function handToolPanShouldWin(e: React.MouseEvent): boolean {
  return e.button === 0 && useCanvasUi.getState().activeTool === 'hand'
}

function GrabButton({ label, action, onClick, color, children }: {
  label: string
  action?: ActionId
  onClick: (e: React.MouseEvent) => void
  color?: string
  children: React.ReactNode
}): React.ReactElement {
  return (
    <Tooltip label={label} action={action}>
      <button
        data-grab-button
        aria-label={label}
        onClick={onClick}
        className="flex items-center justify-center self-center rounded-[10px] text-muted hover:text-primary hover:bg-hover w-[22px] h-[22px]"
        style={{ background: 'transparent', border: 'none', cursor: 'pointer', color: color ?? 'var(--text-secondary)' }}
      >
        {children}
      </button>
    </Tooltip>
  )
}

function sameNodeView(a: ViewNode | undefined, b: ViewNode | undefined): boolean {
  if (a === b) return true
  if (!a || !b) return false
  return a.origin.x === b.origin.x && a.origin.y === b.origin.y
    && a.size.width === b.size.width && a.size.height === b.size.height
    && a.zOrder === b.zOrder && a.isLocked === b.isLocked
    && a.animationState === b.animationState && a.dock === b.dock
}

interface CanvasNodeProps {
  workspaceId: string
  canvasId: string
  nodeId: NodeId
  isFocused: boolean
}

function CanvasNode({ workspaceId, canvasId, nodeId, isFocused }: CanvasNodeProps): React.ReactElement | null {
  ensureStyles()
  const store = useCanvasViewStore()
  const topOverlayTarget = useCanvasTopOverlayTarget()
  const nodeRef = useRef<HTMLDivElement>(null)
  const [isHovered, setIsHovered] = useState(false)
  const node = useCanvasView((s) => s.nodes[nodeId], sameNodeView)
  const isSelected = useCanvasView((s) => isNodeSelected(s, nodeId))
  const isDragging = useIsDragging()
  const isWholeNodeDragSource = useIsDragSource(nodeId)
  const { NodeDock } = canvasSlots()

  // A file or panel drag over an unfocused node: the dim overlay lets it
  // through to the panel content that owns the drop.
  const [fileDragOver, setFileDragOver] = useState(false)
  useEffect(() => {
    if (!fileDragOver) return
    const clear = () => setFileDragOver(false)
    // Guest webviews do not bubble drop or leave into this document; restore
    // click-to-focus once the drag leaves this node, ends, or the mouse moves.
    const onDragOver = (e: DragEvent) => {
      const r = nodeRef.current?.getBoundingClientRect()
      if (!r || e.clientX < r.left || e.clientX >= r.right || e.clientY < r.top || e.clientY >= r.bottom) clear()
    }
    window.addEventListener('dragover', onDragOver, true)
    window.addEventListener('drop', clear, true)
    window.addEventListener('dragend', clear, true)
    window.addEventListener('mousemove', clear, true)
    return () => {
      window.removeEventListener('dragover', onDragOver, true)
      window.removeEventListener('drop', clear, true)
      window.removeEventListener('dragend', clear, true)
      window.removeEventListener('mousemove', clear, true)
    }
  }, [fileDragOver])

  // --- The node's visible panel -------------------------------------------------
  const dock = node?.dock ?? null
  // Only this node's active tab: a tab switch elsewhere does not re-render it.
  const activePanelId = useClientState(workspaceId, (s) => (dock ? activeNodePanelId(dock, s.activeTabs) : null))
  const activePanel = useDocument(workspaceId, (d) => (activePanelId ? d.panels[activePanelId] : undefined))
  const canConnect = useCanConnectFrom(workspaceId, activePanelId)

  // --- Worktree identity follows the visible tab --------------------------------
  // Only with 2+ worktrees, so single-branch work shows no tint.
  const { worktreeOf } = usePanelWorktrees(workspaceId)
  const activeWorktree = worktreeOf(activePanel)
  const activeWorktreeId = activeWorktree?.id ?? null
  const worktreeTint = useWorktreeColor(activeWorktree?.color)
  const hoveredWorktreeId = useCanvasUi((s) => s.hoveredWorktreeId)
  const focusedWorktreeId = useCanvasUi((s) => s.focusedWorktreeId)
  const worktreeHighlight = !!activeWorktreeId && (hoveredWorktreeId === activeWorktreeId || focusedWorktreeId === activeWorktreeId)
  const worktreeDim = !!focusedWorktreeId && activeWorktreeId !== focusedWorktreeId
  const peeked = useCanvasUi((s) => !!s.peekedPanelId && !!dock && dockPanels(dock).includes(s.peekedPanelId as PanelId))

  // The minimap and lens layers read each node's worktree from the store.
  useEffect(() => {
    store.getState().setNodeActiveWorktree(nodeId, activeWorktreeId)
  }, [store, nodeId, activeWorktreeId])
  // Cleared only on unmount, so the group never flickers.
  useEffect(() => () => store.getState().setNodeActiveWorktree(nodeId, null), [store, nodeId])

  // --- Enter animation ------------------------------------------------------------
  useEffect(() => {
    if (node?.animationState !== 'entering') return
    let inner = 0
    const outer = requestAnimationFrame(() => {
      inner = requestAnimationFrame(() => store.getState().setNodeAnimationState(nodeId, 'idle'))
    })
    return () => {
      cancelAnimationFrame(outer)
      cancelAnimationFrame(inner)
    }
  }, [node?.animationState, nodeId, store])

  // --- Dragging -------------------------------------------------------------------
  const startNodeDrag = useCallback((e: React.MouseEvent) => {
    const state = store.getState()
    const current = state.nodes[nodeId]
    const panelId = current ? activeNodePanelId(current.dock, clientStateFor(workspaceId)?.getSnapshot().activeTabs) : null
    if (!current || !canMoveNode(current) || !panelId) return
    // A member of a multi-selection carries the group, so the drag layer
    // moves all of it by the anchor's delta.
    const grouped = isGroupDragMember(state.selection, nodeId)
    const members = grouped
      ? state.selection
        .filter((id) => id !== nodeId)
        .map((id) => state.nodes[id])
        .filter((n): n is ViewNode => canMoveNode(n))
        .map((n) => ({ nodeId: n.id, startOrigin: { x: n.origin.x, y: n.origin.y } }))
      : undefined
    canvasDrag().beginNodeDrag(e.nativeEvent, {
      workspaceId,
      canvasId,
      nodeId,
      panelId,
      ...(grouped ? { startOrigin: { x: current.origin.x, y: current.origin.y }, members } : {}),
    })
  }, [store, nodeId, workspaceId, canvasId])

  // The tab bar: the empty bar moves the node; a tab moves the node when it is
  // the only one, else detaches that tab. In a group, anything moves the group.
  const handleTabBarMouseDown = useCallback((e: React.MouseEvent, panelId?: string) => {
    if (handToolPanShouldWin(e)) return
    const current = store.getState().nodes[nodeId]
    if (!current) return
    if (isGroupDragMember(store.getState().selection, nodeId)) {
      startNodeDrag(e)
      return
    }
    if (panelId && dockPanels(current.dock).length > 1) {
      const stack = stackOfPanel(current.dock, panelId)
      if (stack) {
        canvasDrag().beginTabDrag(e.nativeEvent, { workspaceId, canvasId, nodeId, stackId: stack.id, panelId })
        return
      }
    }
    startNodeDrag(e)
  }, [store, nodeId, startNodeDrag, workspaceId, canvasId])

  // --- Resizing -------------------------------------------------------------------
  const minSizeOf = useCallback((id: NodeId) => {
    const target = store.getState().nodes[id]
    const doc = documentStoreFor(workspaceId)?.getSnapshot()
    const panelId = target ? activeNodePanelId(target.dock, clientStateFor(workspaceId)?.getSnapshot().activeTabs) : null
    return panelMinimumSize(panelId ? doc?.panels[panelId]?.type : undefined)
  }, [store, workspaceId])
  const { handleResizeStart } = useNodeResize(nodeId, store, minSizeOf)
  const handleResizeStartGuarded = useCallback((e: React.MouseEvent, edge: ResizeEdge) => {
    if (handToolPanShouldWin(e)) return
    handleResizeStart(e, edge)
  }, [handleResizeStart])

  // --- Actions --------------------------------------------------------------------
  const handleClose = useCallback(() => {
    const current = store.getState().nodes[nodeId]
    if (current) void canvasHost().closePanels(workspaceId, dockPanels(current.dock))
  }, [store, nodeId, workspaceId])

  const handleToggleLock = useCallback(() => store.getState().toggleLock(nodeId), [store, nodeId])

  // Moves the panel out of the node into the dock stack holding this canvas,
  // next to the canvas tab (client/host's one rule and move).
  const moveIntoDock = useCallback((panelId: PanelId) => {
    canvasHost().moveIntoDock(workspaceId, panelId)
  }, [workspaceId])

  // --- Focus (focus.ts) -------------------------------------------------------------
  const { preferredLeaf, focusThisNode, recordPressedLeaf } = useNodeFocus({ store, workspaceId, nodeId, isFocused, activePanelId })

  const handleClick = useCallback((e: React.MouseEvent) => {
    if (canvasDrag().wasDragged()) return
    if (useCanvasUi.getState().activeTool === 'hand') return
    if (e.shiftKey) {
      store.getState().toggleNodeSelection(nodeId)
      return
    }
    // focusNode collapses the selection to this node and activates it; an
    // active node is already the sole selection.
    if (!isFocused) focusThisNode()
  }, [store, nodeId, isFocused, focusThisNode])

  const handleGrabStripMouseDown = useCallback((e: React.MouseEvent) => {
    if (e.button !== 0 || handToolPanShouldWin(e)) return
    if ((e.target as HTMLElement).closest('[data-grab-button]')) return
    e.stopPropagation()
    if (e.detail === 2) {
      const leaf = preferredLeaf()
      if (leaf) moveIntoDock(leaf)
      return
    }
    startNodeDrag(e)
  }, [preferredLeaf, moveIntoDock, startNodeDrag])

  // The node's menu: its visible panel's menu (the same as its tab's), then
  // what only a canvas node does.
  const handleGrabStripContextMenu = useCallback(async (e: React.MouseEvent) => {
    e.preventDefault()
    e.stopPropagation()
    if (!activePanelId) return
    const nodes = store.getState().nodes
    const node = nodes[nodeId]
    if (!node) return
    const others = Object.values(nodes).filter((other) => other.id !== nodeId)
    const id = await showPanelMenu(workspaceId, activePanelId, {
      extra: [
        [{ id: 'node:lock', label: node.isLocked ? 'Unlock' : 'Lock' }],
        [
          { id: 'node:front', label: 'Move to Front', enabled: others.some((other) => other.zOrder >= node.zOrder) },
          { id: 'node:back', label: 'Move to Back', enabled: others.some((other) => other.zOrder <= node.zOrder) },
        ],
      ],
    })
    switch (id) {
      case 'node:lock': handleToggleLock(); break
      case 'node:front': store.getState().moveToFront(nodeId); break
      case 'node:back': store.getState().moveToBack(nodeId); break
    }
  }, [store, nodeId, activePanelId, workspaceId, handleToggleLock])

  const layered = useCanvasView((s) => layeredEmphasisOf(s.emphasis, nodeId))
  const emphasis = nodeEmphasis({
    ...(layered ? { [layered]: true } : {}),
    worktree: worktreeHighlight && !!worktreeTint,
    peek: peeked,
    focused: isFocused,
    selected: isSelected,
  })
  const { containerStyle, emphasisStyle } = useCanvasNodeStyle({
    node,
    emphasis,
    isHovered,
    isWholeNodeDragSource,
    worktreeColor: worktreeTint,
    worktreeDim,
  })

  if (!node) return null

  const rootIsStack = node.dock.kind === 'stack'
  const controls = (
    <>
      <GrabButton
        label={node.isLocked ? 'Unlock' : 'Lock'}
        onClick={(e) => { e.stopPropagation(); handleToggleLock() }}
        color={node.isLocked ? 'var(--focus-blue)' : undefined}
      >
        {node.isLocked ? <Lock size={TAB_ICON_SIZE} /> : <LockOpen size={TAB_ICON_SIZE} />}
      </GrabButton>
      <GrabButton label="Close" action="closePanel" onClick={(e) => { e.stopPropagation(); handleClose() }}>
        <X size={TAB_ICON_SIZE} />
      </GrabButton>
    </>
  )

  return (
    <>
      {emphasisStyle && (topOverlayTarget
        ? createPortal(<div aria-hidden data-emphasis-for={nodeId} data-emphasis={emphasis ?? undefined} style={emphasisStyle} />, topOverlayTarget)
        : <div aria-hidden data-emphasis-for={nodeId} data-emphasis={emphasis ?? undefined} style={emphasisStyle} />)}
      <div
        ref={nodeRef}
        data-node-id={nodeId}
        data-active-panel-id={activePanelId ?? undefined}
        data-node-active={isFocused ? 'true' : 'false'}
        style={containerStyle}
        onClick={handleClick}
        // A right press inside a panel must not start a canvas pan.
        onMouseDown={(e) => { if (e.button === 2) e.stopPropagation() }}
        onMouseEnter={() => setIsHovered(true)}
        onMouseLeave={() => setIsHovered(false)}
      >
        {/* A split node has no single tab bar to grab, so it gets a strip. */}
        {!rootIsStack && (
          <div
            data-node-grab-strip
            style={{
              height: GRAB_STRIP_HEIGHT,
              display: 'flex',
              alignItems: 'center',
              backgroundColor: 'var(--node-chrome-bg, var(--surface-1))',
              borderBottom: '1px solid var(--border-subtle)',
              flexShrink: 0,
              cursor: 'grab',
            }}
            onMouseDown={handleGrabStripMouseDown}
            onContextMenu={handleGrabStripContextMenu}
          >
            <div style={{ flex: 1, height: '100%' }} />
            <div
              style={{
                display: 'flex',
                alignItems: 'center',
                gap: 2,
                paddingRight: 4,
                opacity: isFocused ? 1 : 0,
                pointerEvents: isFocused ? undefined : 'none',
                transition: 'opacity 150ms ease',
              }}
              onMouseDown={(e) => e.stopPropagation()}
            >
              {controls}
            </div>
          </div>
        )}

        <div
          data-panel-content
          onDragLeave={(e) => {
            // Entering a webview reports relatedTarget null even inside the panel.
            if (!e.relatedTarget) {
              const r = e.currentTarget.getBoundingClientRect()
              if (e.clientX >= r.left && e.clientX < r.right && e.clientY >= r.top && e.clientY < r.bottom) return
            }
            if (!e.currentTarget.contains(e.relatedTarget as Node)) setFileDragOver(false)
          }}
          onDrop={() => setFileDragOver(false)}
          style={{
            position: 'relative',
            height: rootIsStack ? '100%' : `calc(100% - ${GRAB_STRIP_HEIGHT}px)`,
            overflow: 'hidden',
            // Inside the border, so the radius shrinks by that inset.
            clipPath: rootIsStack
              ? 'inset(0 round var(--node-inner-radius))'
              : 'inset(0 round 0 0 var(--node-inner-radius) var(--node-inner-radius))',
          }}
        >
          {/* Dims an unfocused node and takes presses until it is focused. */}
          <div
            data-unfocused-overlay
            onMouseDown={(e) => {
              if (isFocused || e.button !== 0 || handToolPanShouldWin(e)) return
              e.stopPropagation()
              // In a multi-selection no node is active, so presses land here;
              // the drag carries the group.
              startNodeDrag(e)
            }}
            onClick={(e) => {
              if (isFocused) return
              e.stopPropagation()
              if (canvasDrag().wasDragged()) return
              if (e.shiftKey) {
                store.getState().toggleNodeSelection(nodeId)
                return
              }
              store.getState().selectNodes([nodeId])
              focusThisNode()
            }}
            onDragEnter={(e) => {
              if (isFileDrag(e.nativeEvent)) setFileDragOver(true)
            }}
            style={{
              position: 'absolute',
              top: rootIsStack ? 26 : 0,
              left: 0,
              right: 0,
              bottom: 0,
              backgroundColor: 'var(--node-dim-overlay)',
              pointerEvents: isFocused || isDragging || fileDragOver ? 'none' : 'auto',
              cursor: isFocused ? undefined : 'default',
              zIndex: 1,
              opacity: isFocused || isDragging ? 0 : 1,
              transition: 'opacity 150ms ease',
            }}
          />
          <div
            style={{ position: 'relative', zIndex: 0, width: '100%', height: '100%' }}
            onMouseDownCapture={(e) => {
              if (e.button !== 0) return
              recordPressedLeaf(e.target)
              if (isFocused) return
              // A press on a group member starts a group drag in the bubble
              // phase; focusing here first would collapse the selection.
              if (isGroupDragMember(store.getState().selection, nodeId)) return
              focusThisNode()
            }}
          >
            <NodeDock
              workspaceId={workspaceId}
              canvasId={canvasId}
              nodeId={nodeId}
              dock={node.dock}
              onTabBarMouseDown={rootIsStack ? handleTabBarMouseDown : undefined}
              trailingControls={rootIsStack ? controls : undefined}
              dropDisabled={isWholeNodeDragSource}
            />
          </div>
        </div>
      </div>

      {/* The relation port sits outside the node, so it is a sibling of the
          clipped node box, stacked above the resize band. */}
      {!isWholeNodeDragSource && isFocused && activePanelId && canConnect && (
        <div
          data-panel-connection-handles-for={nodeId}
          style={{
            position: 'absolute',
            left: node.origin.x,
            top: node.origin.y,
            width: node.size.width,
            height: node.size.height,
            zIndex: 1200 + node.zOrder,
            pointerEvents: 'none',
          }}
        >
          <PanelRelationHandle workspaceId={workspaceId} sourcePanelId={activePanelId} />
        </div>
      )}

      {/* The resize band overhangs the border into the gutter, so it is a
          sibling of the clipped node box, positioned and stacked with it. */}
      {!isWholeNodeDragSource && (
        <div
          aria-hidden
          data-resize-frame-for={nodeId}
          style={{
            position: 'absolute',
            left: node.origin.x,
            top: node.origin.y,
            width: node.size.width,
            height: node.size.height,
            zIndex: 1000 + node.zOrder,
            pointerEvents: 'none',
          }}
        >
          <NodeResizeOverlay onResizeStart={handleResizeStartGuarded} />
        </div>
      )}
    </>
  )
}

export default React.memo(CanvasNode)
